use ot_client::domain::{
    Repository, RepositoryId, SkillAgentUsage, SkillCallPath, SkillOutcome, SkillOutcomeCounts,
    SkillPathCounts, SkillRepositoryOverride, SkillRepositoryUsage, SkillUsageDay,
    SkillUsageRepository, SkillUsageStats, UnixMillis,
};
use ot_client::{
    CatalogSkill, DiffHunk, DiffLine, DiffLineKind, SkillCopy, SkillCopyDifference,
    SkillDifferences, SkillFileDifference, SkillFileEntry, SkillLineDifference, SkillSource,
};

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
        differences: None,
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
        repository: None,
        path: None,
        sessions: 9,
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
                filter: SkillFilter::default(),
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
            filter: SkillFilter::default(),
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
        filter: SkillFilter::default(),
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
        filter: SkillFilter::default(),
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
    // The sessions take in elsewhere's calls too, so the line says which calls they are of.
    assert_eq!(
        inspector.detail.as_deref(),
        Some("9 sessions, 265 calls across every skill \u{b7} 3 of 5 skills called")
    );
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
    page_of(screen, "ot-plans")
}

fn page_of(screen: &SkillLibraryScreen, name: &str) -> SkillPageView {
    screen.page_view(name, &repositories(), &Ok(repository_id(1)), NOW)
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
                previous_calls: None,
                repositories: Vec::new(),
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
        note: (id == 2).then(|| "In a run that was stopped".to_owned()),
    };
    screen.update(
        Event::Calls {
            generation: calls,
            more: false,
            outcome: Ok(CallsPage {
                items: vec![
                    entry(2, Some(SkillOutcome::Error), SkillCallPath::Command),
                    entry(1, None, SkillCallPath::Subagent),
                ],
                next: None,
            }),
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
    assert_eq!(
        view.activity.calls[0].note.as_deref(),
        Some("In a run that was stopped")
    );
    assert_eq!(view.activity.calls[1].note, None);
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
    assert_eq!(view.meta[3].tone, Tone::Warning);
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
            more: false,
            outcome: Ok(CallsPage {
                items: Vec::new(),
                next: None,
            }),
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
    let view = page_of(&screen, "dataviz");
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
        let view = page_of(&screen, name);
        assert!(view.reader.is_some() && view.reader_message.is_none());
    }
}

fn chip(screen: &mut SkillLibraryScreen, chip: SkillChip, key: Option<&str>) -> Vec<Effect> {
    let key = key.map(str::to_owned);
    send(screen, SkillLibraryInput::SetChip { chip, key })
}

fn chip_view(screen: &SkillLibraryScreen, chip: SkillChip) -> SkillChipView {
    let chips = view(screen).chips;
    chips.into_iter().find(|c| c.chip == chip).expect("a chip")
}

/// `usage.skills` answers with the skills named, as a filter left them.
fn narrowed_to(screen: &mut SkillLibraryScreen, names: &[&str]) {
    let mut narrowed = usage();
    narrowed
        .skills
        .retain(|s| names.contains(&s.skill.as_str()));
    narrowed.calls = narrowed.skills.iter().map(|s| s.calls).sum();
    narrowed.sessions = 2;
    let generation = screen.usage.generation;
    screen.update(
        Event::Usage {
            generation,
            outcome: Ok(narrowed),
        },
        &repositories(),
    );
}

#[test]
fn each_chip_is_sent_as_a_filter_and_any_clears_it() {
    let apex = repository_id(1);
    let cases = [
        (
            SkillChip::Agent,
            "codex".to_owned(),
            "Codex",
            SkillFilter {
                agent: Some("codex".to_owned()),
                ..SkillFilter::default()
            },
        ),
        (
            SkillChip::Repository,
            apex.to_string(),
            "apex",
            SkillFilter {
                repository: Some(apex),
                ..SkillFilter::default()
            },
        ),
        (
            SkillChip::Path,
            "command".to_owned(),
            "You typed the command",
            SkillFilter {
                path: Some(SkillCallPath::Command),
                ..SkillFilter::default()
            },
        ),
    ];
    for (which, key, label, filter) in cases {
        let mut screen = loaded();
        assert_eq!(chip_view(&screen, which).value, None);
        assert!(chip_view(&screen, which).choices[0].selected, "any");
        let effects = chip(&mut screen, which, Some(&key));
        let generation = screen.usage.generation;
        assert_eq!(
            effects,
            [Effect::LoadSkillUsage {
                days: 30,
                filter,
                generation
            }]
        );
        assert_eq!(chip_view(&screen, which).value.as_deref(), Some(label));
        assert!(chip(&mut screen, which, Some(&key)).is_empty(), "the same");
        let effects = chip(&mut screen, which, None);
        let generation = screen.usage.generation;
        assert_eq!(
            effects,
            [Effect::LoadSkillUsage {
                days: 30,
                filter: SkillFilter::default(),
                generation
            }]
        );
    }
    let mut screen = loaded();
    assert!(chip(&mut screen, SkillChip::Agent, Some("cursor")).is_empty());
    let labels: Vec<_> = chip_view(&screen, SkillChip::Repository)
        .choices
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert_eq!(labels, ["Any repository", "apex", "monorepo"]);
}

#[test]
fn a_chip_about_the_calls_keeps_the_skills_called_that_way() {
    for (which, key) in [(SkillChip::Agent, "codex"), (SkillChip::Path, "subagent")] {
        let mut screen = loaded();
        chip(&mut screen, which, Some(key));
        assert_eq!(names(&screen).len(), 5, "nothing is known yet");
        narrowed_to(&mut screen, &["ot-plans", "dataviz"]);
        assert_eq!(names(&screen), ["ot-plans", "dataviz"]);
        let list = view(&screen);
        let counts: Vec<_> = list.tabs.iter().map(|t| t.count).collect();
        assert_eq!(counts, [Some(2), Some(2), Some(3), Some(0), Some(1)]);
        assert_eq!(
            list.inspector.detail.as_deref(),
            Some("2 sessions \u{b7} 2 of 5 skills called")
        );
        assert!(list.footer.starts_with("2 skills"), "{}", list.footer);
        // The skills it never called stay findable.
        let tab = SkillLibraryTab::NeverCalled;
        send(&mut screen, SkillLibraryInput::SetTab { tab });
        assert_eq!(names(&screen), ["release", "flaky", "docs:docx"]);
        let tab = SkillLibraryTab::All;
        send(&mut screen, SkillLibraryInput::SetTab { tab });
        narrowed_to(&mut screen, &[]);
    }
}

#[test]
fn the_repository_chip_keeps_what_it_carries_and_chips_combine() {
    let mut screen = loaded();
    let apex = repository_id(1).to_string();
    let monorepo = repository_id(2).to_string();
    chip(&mut screen, SkillChip::Repository, Some(&monorepo));
    assert_eq!(
        sorted(names(&screen)),
        ["dataviz", "docs:docx", "flaky", "ot-plans"],
        "before any answer"
    );
    chip(&mut screen, SkillChip::Repository, Some(&apex));
    narrowed_to(&mut screen, &["ot-plans", "flaky"]);
    assert_eq!(
        sorted(names(&screen)),
        ["dataviz", "docs:docx", "flaky", "ot-plans", "release"]
    );
    assert_eq!(view(&screen).inspector.calls.as_deref(), Some("250"));

    let effects = chip(&mut screen, SkillChip::Agent, Some("claude"));
    let combined = SkillFilter {
        agent: Some("claude".to_owned()),
        repository: Some(repository_id(1)),
        path: None,
    };
    assert!(
        matches!(&effects[..], [Effect::LoadSkillUsage { filter, .. }] if *filter == combined),
        "{effects:?}"
    );
    narrowed_to(&mut screen, &["ot-plans", "flaky"]);
    assert_eq!(names(&screen), ["ot-plans", "flaky"]);
    narrowed_to(&mut screen, &["elsewhere"]);
    assert_eq!(
        view(&screen).empty_message.as_deref(),
        Some("No skill matches the filters.")
    );
    // Only calls of skills that are not listed: no sessions beside no calls.
    assert_eq!(
        view(&screen).inspector.detail.as_deref(),
        Some("0 of 5 skills called")
    );
}

#[test]
fn a_chips_stale_answer_is_dropped_and_the_badge_follows_the_chip() {
    let mut screen = loaded();
    chip(&mut screen, SkillChip::Agent, Some("claude"));
    let stale = screen.usage.generation;
    chip(&mut screen, SkillChip::Agent, Some("codex"));
    screen.update(
        Event::Usage {
            generation: stale,
            outcome: Ok(usage()),
        },
        &repositories(),
    );
    assert_eq!(row(&screen, "ot-plans").calls, SkillCallsView::Loading);
    assert_eq!(screen.badge().as_deref(), Some("1 to check"), "reading");
    narrowed_to(&mut screen, &["ot-plans"]);
    assert_eq!(screen.badge(), None, "codex called no skill worth a look");
    // A page counts every call: the narrowed ones do not stand in for them.
    screen.open_page("ot-plans", &repositories());
    assert_eq!(page(&screen).activity.tiles[0].value, "\u{2014}");
    chip(&mut screen, SkillChip::Agent, None);
    assert_eq!(screen.badge(), None, "reading");
    narrowed_to(&mut screen, &["ot-plans", "flaky"]);
    assert_eq!(screen.badge().as_deref(), Some("1 to check"));
}

#[test]
fn every_flagged_skill_says_which_rule_flagged_it() {
    let reason = |outcomes: SkillOutcomeCounts, differs: bool, hidden: bool| {
        let mut screen = opened();
        let mut summary = usage();
        summary.skills = vec![stats("flaky", outcomes, MIN)];
        answer(&mut screen, Ok(summary));
        let catalog = screen.catalog.value.as_mut().expect("the catalog");
        let flaky = &mut catalog.skills[2];
        (flaky.differs, flaky.hidden_globally) = (differs, hidden);
        (
            row(&screen, "flaky").attention_reason,
            screen.badge().is_some(),
        )
    };
    let says = |text: &str, counts: bool| (Some(text.to_owned()), counts);
    assert_eq!(
        reason(ends(31, 7, 0, 0), true, false),
        says("7 of 38 calls ended in an error", true)
    );
    assert_eq!(
        reason(ends(5, 0, 7, 0), false, false),
        says("7 of 12 calls were abandoned", true)
    );
    assert_eq!(
        reason(ends(9, 0, 0, 0), true, false),
        says("Its copies differ", false)
    );
    // At the thresholds, and just short of them.
    assert_eq!(
        reason(ends(17, 3, 0, 0), false, false),
        says("3 of 20 calls ended in an error", true)
    );
    assert_eq!(reason(ends(18, 2, 0, 0), false, false), (None, false));
    assert_eq!(
        reason(ends(6, 0, 2, 0), false, false),
        says("2 of 8 calls were abandoned", true)
    );
    assert_eq!(reason(ends(7, 0, 2, 0), false, false), (None, false));
    assert_eq!(reason(ends(0, 4, 0, 0), false, false), (None, false));
    assert_eq!(reason(ends(0, 9, 0, 0), true, true), (None, false));
}

fn detail(previous_calls: Option<u64>) -> SkillUsageDetail {
    let in_repository = |id: Option<u128>, calls| SkillRepositoryUsage {
        repository: id.map(|id| SkillUsageRepository {
            id: repository_id(id),
            name: String::new(),
        }),
        calls,
        outcomes: ends(calls, 0, 0, 0),
    };
    SkillUsageDetail {
        skill: "ot-plans".to_owned(),
        start: UnixMillis(0),
        end: UnixMillis(NOW),
        agent: None,
        stats: Some(stats("ot-plans", ends(196, 6, 4, 6), 4 * MIN)),
        previous_calls,
        repositories: vec![in_repository(Some(1), 171), in_repository(None, 41)],
        daily: Vec::new(),
        last_scanned_at: None,
    }
}

fn answer_detail(screen: &mut SkillLibraryScreen, detail: SkillUsageDetail) {
    let generation = screen.detail.generation;
    screen.update(
        Event::Detail {
            generation,
            outcome: Ok(detail),
        },
        &repositories(),
    );
}

#[test]
fn the_calls_tile_says_the_change_only_when_the_daemon_knows_the_days_before() {
    let mut screen = loaded();
    screen.open_page("ot-plans", &repositories());
    let mut change = |previous| {
        answer_detail(&mut screen, detail(previous));
        page(&screen).activity.tiles[0].detail.clone()
    };
    assert_eq!(change(None), None);
    for (previous, says) in [
        (180, "\u{2191} 18% on the 30 days before"),
        (265, "\u{2193} 20% on the 30 days before"),
        (212, "As many as the 30 days before"),
        (0, "None in the 30 days before"),
    ] {
        assert_eq!(change(Some(previous)).as_deref(), Some(says));
    }
    let mut unused = detail(Some(0));
    unused.stats = None;
    answer_detail(&mut screen, unused);
    let tile = &page(&screen).activity.tiles[0];
    assert_eq!((tile.value.as_str(), &tile.detail), ("0", &None));
}

#[test]
fn a_repository_named_with_its_owner_is_not_labelled_with_it_twice() {
    let mut catalog = repositories();
    let mut named = catalog.repository(repository_id(1)).unwrap().clone();
    named.name = "OpenThrottle/apex".to_owned();
    catalog.put_repository(named);
    for (id, label) in [(1, "OpenThrottle / apex"), (2, "OpenThrottle / monorepo")] {
        assert_eq!(
            super::page::repository_label(repository_id(id), &catalog).as_deref(),
            Some(label)
        );
    }
}

#[test]
fn where_it_loads_counts_the_calls_in_each_repository() {
    let mut screen = loaded();
    screen.open_page("ot-plans", &repositories());
    let calls = |screen: &SkillLibraryScreen| -> Vec<Option<String>> {
        let locations = page(screen).inspector.locations;
        locations.into_iter().map(|l| l.calls).collect()
    };
    assert_eq!(calls(&screen), [None, None], "not read yet");
    answer_detail(&mut screen, detail(None));
    let known = ["171 calls", "0 calls"].map(|text| Some(text.to_owned()));
    assert_eq!(calls(&screen), known);
    let mut without = detail(None);
    without.repositories.clear();
    answer_detail(&mut screen, without);
    assert_eq!(calls(&screen), [None, None], "an otd that cannot say");
}

/// [`skills`] with how ot-plans' copies differ.
fn differing(older: bool) -> SkillCatalog {
    let mut catalog = skills();
    let plans = &mut catalog.skills[3];
    plans.copies[0].path = "/apex/plans".to_owned();
    plans.copies[1].path = "/monorepo/plans".to_owned();
    plans.differences = Some(SkillDifferences {
        reference: "/apex/plans".to_owned(),
        copies: vec![SkillCopyDifference {
            path: "/monorepo/plans".to_owned(),
            differing: vec!["SKILL.md".to_owned()],
            missing: vec!["references/ledger.md".to_owned()],
            extra: Vec::new(),
            skill_file: Some(SkillLineDifference {
                lines: 14,
                only_in_reference: 14,
                only_in_copy: 0,
            }),
            older,
        }],
    });
    catalog
}

fn answer_catalog(screen: &mut SkillLibraryScreen, catalog: SkillCatalog) -> Vec<Effect> {
    let generation = screen.catalog.start();
    screen.update(
        Event::Catalog {
            generation,
            outcome: Ok(catalog),
        },
        &repositories(),
    )
}

fn compare_page(older: bool) -> SkillLibraryScreen {
    let mut screen = loaded();
    answer_catalog(&mut screen, differing(older));
    screen.open_page("ot-plans", &repositories());
    screen
}

#[test]
fn a_differing_copy_is_behind_only_when_it_is_older() {
    for (older, says) in [
        (true, "monorepo's SKILL.md is 14 lines behind apex's."),
        (
            false,
            "monorepo's SKILL.md differs from apex's by 14 lines.",
        ),
    ] {
        let mut screen = compare_page(older);
        let inspector = page(&screen).inspector;
        assert_eq!(inspector.differ_note, None);
        assert_eq!(inspector.differences[0].note, says);
        assert_eq!(inspector.differences[0].compare_label, "Compare the copies");
        assert_eq!(inspector.differences[0].compare_disabled_reason, None);
        screen.set_online(false);
        let path = "/monorepo/plans".to_owned();
        assert!(send(&mut screen, SkillLibraryInput::CompareCopies { path }).is_empty());
        assert!(
            page(&screen).inspector.differences[0]
                .compare_disabled_reason
                .is_some()
        );
    }
    let mut other = differing(false);
    if let Some(differences) = &mut other.skills[3].differences {
        differences.copies[0].differing.clear();
        differences.copies[0].skill_file = None;
    }
    let mut screen = compare_page(false);
    answer_catalog(&mut screen, other);
    assert_eq!(
        page(&screen).inspector.differences[0].note,
        "monorepo's copy differs from apex's in 1 file."
    );
}

#[test]
fn comparing_reads_a_file_of_both_copies_and_drops_another_files_answer() {
    let mut screen = compare_page(true);
    let load = |effects: Vec<Effect>| match effects.as_slice() {
        [
            Effect::CompareSkillCopies {
                skill,
                from,
                to,
                file,
                generation,
            },
        ] => {
            assert_eq!(
                (skill.as_str(), from.as_str(), to.as_str()),
                ("ot-plans", "/monorepo/plans", "/apex/plans")
            );
            (file.clone(), *generation)
        }
        _ => panic!("{effects:?}"),
    };
    let comparison = |file: &str, difference| SkillFileComparison {
        name: "ot-plans".to_owned(),
        file: file.to_owned(),
        from: "/monorepo/plans".to_owned(),
        to: "/apex/plans".to_owned(),
        in_from: true,
        in_to: true,
        difference,
    };
    let path = "/elsewhere".to_owned();
    assert!(send(&mut screen, SkillLibraryInput::CompareCopies { path }).is_empty());
    assert_eq!(page(&screen).compare, None);

    let path = "/monorepo/plans".to_owned();
    let (file, first) = load(send(&mut screen, SkillLibraryInput::CompareCopies { path }));
    assert_eq!(file, "SKILL.md");
    let open = page(&screen).compare.expect("open");
    assert_eq!(open.heading, "From monorepo's copy to apex's");
    assert_eq!(
        open.message.as_deref(),
        Some("Comparing the copies\u{2026}")
    );
    let files: Vec<_> = open
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.label.as_str(), f.selected))
        .collect();
    assert_eq!(
        files,
        [
            ("SKILL.md", "Changed", true),
            ("references/ledger.md", "Only in apex", false)
        ]
    );

    let file = "references/ledger.md".to_owned();
    let (_, second) = load(send(&mut screen, SkillLibraryInput::CompareFile { file }));
    let lines = || SkillFileDifference::Lines {
        additions: 1,
        deletions: 0,
        hunks: vec![DiffHunk {
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: 1,
            header: "@@ -0,0 +1,1 @@".to_owned(),
            lines: vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "# Ledger".to_owned(),
                no_newline_at_eof: false,
            }],
        }],
    };
    screen.update(
        Event::Comparison {
            generation: first,
            outcome: Ok(comparison("SKILL.md", SkillFileDifference::TooLarge)),
        },
        &repositories(),
    );
    let open = page(&screen).compare.expect("open");
    assert!(open.hunks.is_empty() && open.message.is_some(), "stale");
    screen.update(
        Event::Comparison {
            generation: second,
            outcome: Ok(comparison("references/ledger.md", lines())),
        },
        &repositories(),
    );
    let open = page(&screen).compare.expect("open");
    assert_eq!((open.additions, open.deletions), (1, 0));
    assert_eq!(open.message, None);
    assert_eq!(open.hunks[0].lines[0].new_line, Some(1));

    // Reading the catalog again reads the file again, and closes what no longer differs.
    let (file, _) = load(answer_catalog(&mut screen, differing(true)));
    assert_eq!(file, "references/ledger.md");
    assert!(answer_catalog(&mut screen, skills()).is_empty());
    assert_eq!(page(&screen).compare, None);
}

#[test]
fn a_comparison_says_when_it_failed_and_closes_with_its_page() {
    let mut screen = compare_page(true);
    let open = |screen: &mut SkillLibraryScreen| {
        let path = "/monorepo/plans".to_owned();
        send(screen, SkillLibraryInput::CompareCopies { path });
    };
    open(&mut screen);
    let generation = screen.comparison.generation;
    screen.update(
        Event::Comparison {
            generation,
            outcome: Err(failed()),
        },
        &repositories(),
    );
    let message = page(&screen).compare.and_then(|c| c.message);
    assert_eq!(message.as_deref(), Some("The copies could not be compared"));
    send(&mut screen, SkillLibraryInput::CloseComparison);
    assert_eq!(page(&screen).compare, None);
    open(&mut screen);
    screen.open_page("flaky", &repositories());
    screen.open_page("ot-plans", &repositories());
    assert_eq!(page(&screen).compare, None);
}

#[test]
fn a_thread_starts_where_the_skill_is_or_in_the_current_repository() {
    let (apex, monorepo) = (repository_id(1), repository_id(2));
    let screen = loaded();
    let start = |screen: &SkillLibraryScreen, catalog: &Catalog, name: &str, current| {
        screen.thread_repository(name, catalog, current, |_| true)
    };
    let mut catalog = repositories();
    // It is in both, whichever is current.
    assert_eq!(
        start(&screen, &catalog, "ot-plans", Some(monorepo)),
        Ok(apex)
    );
    assert_eq!(
        start(&screen, &catalog, "flaky", Some(monorepo)),
        Ok(monorepo)
    );
    assert_eq!(
        start(&screen, &catalog, "docs:docx", Some(monorepo)),
        Ok(monorepo)
    );
    assert_eq!(start(&screen, &catalog, "flaky", None), Ok(apex), "any");
    assert!(start(&screen, &catalog, "elsewhere", Some(apex)).is_err());
    assert!(
        start(&screen, &catalog, "dataviz", Some(apex)).is_err(),
        "hidden"
    );
    // A repository whose checkout is gone, then an archived one.
    let only_monorepo = screen.thread_repository("ot-plans", &catalog, None, |id| id == monorepo);
    assert_eq!(only_monorepo, Ok(monorepo));
    let mut archived = catalog.repository(apex).expect("apex").clone();
    archived.archived_at = Some(UnixMillis(1));
    catalog.put_repository(archived);
    assert_eq!(start(&screen, &catalog, "ot-plans", None), Ok(monorepo));
    assert_eq!(
        start(&screen, &catalog, "release", Some(monorepo)),
        Err("No repository that carries it can start a thread".to_owned())
    );
    assert_eq!(
        start(&screen, &Catalog::default(), "flaky", None),
        Err("Add a repository to start a thread in".to_owned())
    );
    // A repository that hides it is passed over.
    let mut screen = loaded();
    let mut hides = skills();
    hides.skills[3].repository_overrides = vec![SkillRepositoryOverride {
        repository_id: apex,
        hidden: true,
    }];
    answer_catalog(&mut screen, hides);
    assert_eq!(
        start(&screen, &repositories(), "ot-plans", None),
        Ok(monorepo)
    );
}

#[test]
fn the_thread_action_carries_its_reason_when_disabled() {
    let screen = loaded();
    let action = |thread: &Result<RepositoryId, String>| {
        let view = screen.page_view("ot-plans", &repositories(), thread, NOW);
        view.toolbar.primary.expect("the action").action
    };
    let enabled = action(&Ok(repository_id(1)));
    assert_eq!(enabled.label, "Start a thread with it");
    assert!(enabled.enabled());
    let disabled = action(&Err("No repository".to_owned()));
    assert_eq!(disabled.disabled_reason.as_deref(), Some("No repository"));
}

fn call(id: i64) -> SkillCallEntry {
    SkillCallEntry {
        id,
        called_at: UnixMillis(NOW - (100 - id) * MIN),
        agent: "claude".to_owned(),
        path: SkillCallPath::Tool,
        outcome: None,
        session_id: format!("{id:08}-more"),
        repository: None,
        branch: None,
        chat: None,
        run: None,
        note: None,
    }
}

fn cursor(id: i64) -> ot_client::Cursor {
    ot_client::Cursor::new(call(id).called_at, id)
}

/// `usage.skillCalls` answers the request of `generation`.
fn answer_calls(
    screen: &mut SkillLibraryScreen,
    generation: u64,
    more: bool,
    ids: &[i64],
    next: Option<i64>,
) {
    let outcome = Ok(CallsPage {
        items: ids.iter().copied().map(call).collect(),
        next: next.map(cursor),
    });
    screen.update(
        Event::Calls {
            generation,
            more,
            outcome,
        },
        &repositories(),
    );
}

/// ot-plans' page with calls 9 and 8 read, and more after them.
fn calls_page() -> SkillLibraryScreen {
    let mut screen = loaded();
    screen.open_page("ot-plans", &repositories());
    let generation = screen.calls.generation;
    answer_calls(&mut screen, generation, false, &[9, 8], Some(8));
    screen
}

fn call_ids(screen: &SkillLibraryScreen) -> Vec<String> {
    page(screen).calls.rows.into_iter().map(|r| r.id).collect()
}

#[test]
fn show_more_appends_the_next_page_of_calls() {
    let mut screen = calls_page();
    assert_eq!(call_ids(&screen), ["9", "8"]);
    let calls = page(&screen).calls;
    assert_eq!(calls.show_more_label.as_deref(), Some("Show more"));
    assert!(calls.can_show_more && !calls.loading_more);

    let generation = screen.calls.generation;
    assert_eq!(
        send(&mut screen, SkillLibraryInput::ShowMoreCalls),
        [Effect::LoadSkillCalls {
            skill: "ot-plans".to_owned(),
            days: 30,
            after: Some(cursor(8)),
            generation,
        }]
    );
    let calls = page(&screen).calls;
    assert!(calls.loading_more && !calls.can_show_more);
    assert!(send(&mut screen, SkillLibraryInput::ShowMoreCalls).is_empty());

    // One the first page already had is not listed twice.
    answer_calls(&mut screen, generation, true, &[8, 7], None);
    assert_eq!(call_ids(&screen), ["9", "8", "7"]);
    let calls = page(&screen).calls;
    assert!(calls.show_more_label.is_none() && !calls.loading_more);
    assert!(send(&mut screen, SkillLibraryInput::ShowMoreCalls).is_empty());
}

#[test]
fn a_stale_page_of_calls_is_dropped() {
    // The range changed, the calls were read again, or the app went offline meanwhile.
    for change in 0..3 {
        let mut screen = calls_page();
        send(&mut screen, SkillLibraryInput::ShowMoreCalls);
        let generation = screen.calls.generation;
        match change {
            0 => {
                let range = SkillRange::Week;
                send(&mut screen, SkillLibraryInput::SetRange { range });
            }
            1 => {
                screen.update(Event::Scanned, &repositories());
            }
            _ => screen.set_online(false),
        }
        answer_calls(&mut screen, generation, true, &[7], None);
        let kept: &[&str] = if change == 0 { &[] } else { &["9", "8"] };
        assert_eq!(call_ids(&screen), kept);
        assert!(!page(&screen).calls.loading_more);
    }
    // Nor does another skill's first page show on this one.
    let mut screen = calls_page();
    let generation = screen.calls.generation;
    screen.open_page("flaky", &repositories());
    answer_calls(&mut screen, generation, false, &[5], None);
    assert!(page_of(&screen, "flaky").calls.rows.is_empty());
}

#[test]
fn a_failed_page_of_calls_keeps_the_rows() {
    let fail = |screen: &mut SkillLibraryScreen, more| {
        let generation = screen.calls.generation;
        let outcome = Err(failed());
        screen.update(
            Event::Calls {
                generation,
                more,
                outcome,
            },
            &repositories(),
        );
    };
    let mut screen = calls_page();
    send(&mut screen, SkillLibraryInput::ShowMoreCalls);
    fail(&mut screen, true);
    let calls = page(&screen).calls;
    assert_eq!(calls.error.as_deref(), Some("More calls could not be read"));
    assert!(calls.can_show_more && calls.rows.len() == 2);

    screen.update(Event::Refresh, &repositories());
    fail(&mut screen, false);
    let calls = page(&screen).calls;
    assert_eq!(
        calls.error.as_deref(),
        Some("The calls could not be read again")
    );
    assert!(calls.rows.len() == 2 && calls.message.is_none());
}

#[test]
fn a_call_opens_its_run_or_its_chat_or_says_its_session() {
    use ot_client::domain::{ChatId, PlanId, RunId, SkillCallChat, SkillCallRun};
    let (chat, plan, run) = (ChatId::new_v7(), PlanId::new_v7(), RunId::new_v7());
    let mut screen = calls_page();
    let held = screen.calls.value.as_mut().expect("calls");
    let chat_of = SkillCallChat {
        id: chat,
        title: "Fix the list".to_owned(),
    };
    held.items[0].chat = Some(chat_of.clone());
    // A run's session may be a chat too: the run wins.
    held.items[1].chat = Some(chat_of);
    held.items[1].run = Some(SkillCallRun {
        id: run,
        plan_id: plan,
        plan_title: "Skills Library".to_owned(),
    });
    held.items.push(call(7));
    let rows = page(&screen).calls.rows;
    let found: Vec<_> = rows.into_iter().map(|r| (r.title, r.open)).collect();
    assert_eq!(
        found,
        [
            (
                "Fix the list".to_owned(),
                Some(crate::app::Intent::OpenChat {
                    chat_id: Some(chat.to_string()),
                })
            ),
            (
                "Skills Library".to_owned(),
                Some(crate::app::Intent::OpenRun {
                    plan_id: plan.to_string(),
                    run_id: Some(run.to_string()),
                })
            ),
            ("Session 00000007".to_owned(), None),
        ]
    );
}

#[test]
fn the_calls_tab_says_why_it_is_empty_and_marks_its_rows_offline() {
    let mut screen = loaded();
    screen.open_page("ot-plans", &repositories());
    let message = |screen: &SkillLibraryScreen| page(screen).calls.message;
    assert_eq!(message(&screen).as_deref(), Some("Reading calls\u{2026}"));
    let generation = screen.calls.generation;
    answer_calls(&mut screen, generation, false, &[], None);
    assert_eq!(
        message(&screen).as_deref(),
        Some("No calls in the last 30 days")
    );

    let mut screen = calls_page();
    screen.set_online(false);
    let calls = page(&screen).calls;
    assert_eq!(calls.rows.len(), 2);
    assert_eq!(
        calls.offline_label.as_deref(),
        Some("Offline: these calls may be out of date")
    );
    assert!(calls.show_more_label.is_some() && !calls.can_show_more);
    assert!(send(&mut screen, SkillLibraryInput::ShowMoreCalls).is_empty());

    let mut screen = loaded();
    screen.set_online(false);
    screen.open_page("ot-plans", &repositories());
    assert_eq!(
        message(&screen).as_deref(),
        Some("Offline: the calls load once the daemon is back")
    );
}

#[test]
fn the_tabs_count_and_all_calls_leads_to_the_calls_tab() {
    let mut screen = calls_page();
    let view = page(&screen);
    let tabs: Vec<_> = view
        .tabs
        .iter()
        .map(|t| (t.label.as_str(), t.count))
        .collect();
    assert_eq!(
        tabs,
        [
            ("Activity", None),
            ("SKILL.md", None),
            ("Files", Some(1)),
            ("Calls", Some(212)),
            ("Repositories", Some(2)),
        ]
    );
    let link = view.activity.all_calls_label;
    assert_eq!(link.as_deref(), Some("All 212 calls"));
    let tab = SkillPageTab::Calls;
    assert!(send(&mut screen, SkillLibraryInput::SetPageTab { tab }).is_empty());
    let view = page(&screen);
    assert_eq!(view.tab, SkillPageTab::Calls);
    assert!(view.reader.is_none() && view.reader_message.is_none());

    let mut unread = opened();
    unread.open_page("ot-plans", &repositories());
    let view = page(&unread);
    assert!(view.tabs.iter().all(|t| t.count.is_none()));
    assert_eq!(view.activity.all_calls_label, None);
}

#[test]
fn recent_calls_stay_one_page_while_the_calls_tab_grows() {
    let mut screen = calls_page();
    send(&mut screen, SkillLibraryInput::ShowMoreCalls);
    let ids: Vec<i64> = (10..60).collect();
    let generation = screen.calls.generation;
    answer_calls(&mut screen, generation, true, &ids, None);
    let view = page(&screen);
    assert_eq!((view.activity.calls.len(), view.calls.rows.len()), (20, 52));
}

#[test]
fn the_repositories_tab_lists_each_copy() {
    let mut catalog = differing(true);
    catalog.skills[3].repository_overrides = vec![SkillRepositoryOverride {
        repository_id: repository_id(2),
        hidden: true,
    }];
    let mut screen = loaded();
    answer_catalog(&mut screen, catalog);
    screen.open_page("ot-plans", &repositories());
    answer_detail(&mut screen, detail(None));
    let view = page(&screen).repositories;
    assert_eq!((view.message, view.offline_label), (None, None));
    let [apex, monorepo] = view.rows.as_slice() else {
        panic!("{:?}", view.rows);
    };
    assert_eq!(apex.label, "OpenThrottle / apex");
    assert_eq!(apex.path, "/apex/plans");
    assert_eq!(apex.state_label, "Shown");
    assert_eq!(apex.calls.as_deref(), Some("171 calls"));
    assert_eq!(apex.difference.as_deref(), Some("Newest copy"));
    assert!(!apex.can_compare);
    assert_eq!(apex.toggle_label.as_deref(), Some("Hide here"));

    assert_eq!(monorepo.label, "OpenThrottle / monorepo");
    assert!(!monorepo.shown);
    assert_eq!(monorepo.calls.as_deref(), Some("0 calls"));
    assert_eq!(monorepo.difference.as_deref(), Some("14 lines behind"));
    assert_eq!(monorepo.difference_tone, Tone::Warning);
    assert!(monorepo.can_compare);
    assert_eq!(monorepo.toggle_label.as_deref(), Some("Show here"));

    let path = "/monorepo/plans".to_owned();
    let reveal = SkillLibraryInput::RevealCopy { path: path.clone() };
    let path = "/monorepo/plans/SKILL.md".to_owned();
    assert_eq!(
        send(&mut screen, reveal),
        [Effect::RevealPath { path: path.clone() }]
    );
    let open = SkillLibraryInput::OpenCopyInEditor {
        path: "/monorepo/plans".to_owned(),
    };
    assert_eq!(send(&mut screen, open), [Effect::OpenInEditor { path }]);
    let elsewhere = SkillLibraryInput::RevealCopy {
        path: "/etc".to_owned(),
    };
    assert!(send(&mut screen, elsewhere).is_empty());

    let standing = |older| {
        let rows = page(&compare_page(older)).repositories.rows;
        rows[1].difference.clone()
    };
    assert_eq!(standing(false).as_deref(), Some("Differs by 14 lines"));
}

#[test]
fn a_skill_no_repository_carries_says_where_it_lives() {
    let mut screen = loaded();
    for (name, label) in [("flaky", "On this Mac"), ("docs:docx", "The docs plugin")] {
        screen.open_page(name, &repositories());
        answer_detail(&mut screen, detail(None));
        let view = page_of(&screen, name).repositories;
        assert_eq!(
            view.message.as_deref(),
            Some("No repository carries this skill")
        );
        let [row] = view.rows.as_slice() else {
            panic!("{:?}", view.rows);
        };
        assert_eq!(row.label, label);
        assert_eq!(row.calls.as_deref(), Some("212 calls"));
        assert!(row.repository_id.is_none() && row.toggle_label.is_none());
        assert_eq!(row.difference, None);
    }
}

#[test]
fn hiding_for_one_repository_writes_its_override_and_updates_the_row() {
    use ot_client::domain::SkillScope;
    let hide = |screen: &mut SkillLibraryScreen, n, hidden| {
        let repository_id = repository_id(n).to_string();
        let effects = send(
            screen,
            SkillLibraryInput::SetHiddenIn {
                repository_id,
                hidden,
            },
        );
        match effects.as_slice() {
            [] => None,
            [
                Effect::SetSkillHidden {
                    name,
                    scope,
                    hidden,
                },
            ] => {
                assert_eq!(name.as_str(), "ot-plans");
                assert_eq!(*scope, SkillScope::Repository(self::repository_id(n)));
                Some(*hidden)
            }
            other => panic!("{other:?}"),
        }
    };
    let mut screen = loaded();
    screen.open_page("ot-plans", &repositories());
    assert_eq!(hide(&mut screen, 1, true), Some(Some(true)));
    assert_eq!(hide(&mut screen, 1, false), Some(None), "as everywhere");
    assert_eq!(hide(&mut screen, 3, true), None, "it has no copy there");

    let mut catalog = skills();
    catalog.skills[3].repository_overrides = vec![SkillRepositoryOverride {
        repository_id: repository_id(1),
        hidden: true,
    }];
    let shown = |screen: &SkillLibraryScreen| -> Vec<bool> {
        let rows = page(screen).repositories.rows;
        rows.iter().map(|row| row.shown).collect()
    };
    assert_eq!(shown(&screen), [true, true]);
    answer_catalog(&mut screen, catalog);
    assert_eq!(shown(&screen), [false, true]);

    // Hidden everywhere: showing it in one repository is what needs writing.
    let mut catalog = skills();
    catalog.skills[3].hidden_globally = true;
    answer_catalog(&mut screen, catalog);
    assert_eq!(shown(&screen), [false, false]);
    assert_eq!(hide(&mut screen, 1, false), Some(Some(false)));
    assert_eq!(hide(&mut screen, 1, true), Some(None));

    screen.set_online(false);
    assert_eq!(hide(&mut screen, 1, false), None);
    let view = page(&screen).repositories;
    assert_eq!(view.rows.len(), 2);
    assert_eq!(
        view.offline_label.as_deref(),
        Some("Offline: this may be out of date")
    );
    assert!(view.rows[0].toggle_disabled_reason.is_some());
}

// Plan 01a26736 reproduces what the review of PR 190 read in the diff. Each test below pins the
// misleading figure as it is today; the task that fixes one flips its assertions.

#[test]
fn the_session_count_says_when_it_covers_calls_the_list_leaves_out() {
    let summary = |skills: Vec<SkillUsageStats>, sessions| SkillUsageSummary {
        sessions,
        calls: skills.iter().map(|s| s.calls).sum(),
        skills,
        ..usage()
    };
    let mut plans = stats("ot-plans", ends(10, 0, 0, 0), MIN);
    plans.sessions = 1;
    let mut elsewhere = stats("elsewhere", ends(50, 0, 0, 0), MIN);
    elsewhere.sessions = 5;

    // The listed skill's 10 calls beside the sessions of all 60: the line names the 60.
    let mut screen = opened();
    answer(&mut screen, Ok(summary(vec![plans.clone(), elsewhere], 6)));
    let inspector = view(&screen).inspector;
    assert_eq!(inspector.calls.as_deref(), Some("10"));
    assert_eq!(
        inspector.detail.as_deref(),
        Some("6 sessions, 60 calls across every skill \u{b7} 1 of 5 skills called")
    );

    // Every call is a listed one: the sessions are of the calls above them.
    let mut screen = opened();
    answer(&mut screen, Ok(summary(vec![plans], 1)));
    let inspector = view(&screen).inspector;
    assert_eq!(inspector.calls.as_deref(), Some("10"));
    assert_eq!(
        inspector.detail.as_deref(),
        Some("1 session \u{b7} 1 of 5 skills called")
    );
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names
}

fn worth_tab(screen: &SkillLibraryScreen) -> Option<u32> {
    view(screen)
        .tabs
        .into_iter()
        .find(|t| t.tab == SkillLibraryTab::WorthALook)
        .and_then(|t| t.count)
}

#[test]
fn the_repository_chip_keeps_the_skills_of_this_mac_and_of_plugins() {
    let mut screen = loaded();
    let mut catalog = skills();
    // Only monorepo loads these: its own skill, and a plugin installed for it alone.
    catalog.skills.extend([
        skill(
            "mono-only",
            vec![copy(SkillSource::Repository, Some(2), None)],
        ),
        skill(
            "mono-plugin",
            vec![copy(SkillSource::Plugin, Some(2), Some("mono"))],
        ),
    ]);
    answer_catalog(&mut screen, catalog);
    let apex = repository_id(1).to_string();
    chip(&mut screen, SkillChip::Repository, Some(&apex));
    let loads = ["dataviz", "docs:docx", "flaky", "ot-plans", "release"];
    assert_eq!(sorted(names(&screen)), loads, "before any answer");
    narrowed_to(&mut screen, &["ot-plans", "flaky"]);
    assert_eq!(sorted(names(&screen)), loads);
    assert_eq!(view(&screen).inspector.calls.as_deref(), Some("250"));
    // A skill called in apex stays, whatever its copies are now.
    let mut called = usage();
    called.skills = vec![stats("mono-only", ends(4, 0, 0, 0), MIN)];
    called.calls = 4;
    let generation = screen.usage.generation;
    screen.update(
        Event::Usage {
            generation,
            outcome: Ok(called),
        },
        &repositories(),
    );
    assert!(names(&screen).contains(&"mono-only".to_owned()));
    assert!(!names(&screen).contains(&"mono-plugin".to_owned()));
}

#[test]
fn the_badge_is_the_worth_a_look_count_under_the_chips() {
    // A chip set before the first answer: the badge appears with the list's count.
    let mut screen = opened();
    chip(&mut screen, SkillChip::Agent, Some("claude"));
    let generation = screen.catalog.generation;
    screen.update(
        Event::Catalog {
            generation,
            outcome: Ok(skills()),
        },
        &repositories(),
    );
    narrowed_to(&mut screen, &["ot-plans", "flaky", "dataviz"]);
    assert_eq!(worth_tab(&screen), Some(1), "flaky is worth a look");
    assert_eq!(screen.badge().as_deref(), Some("1 to check"));

    // A repository whose calls of flaky are fine: neither counts it.
    let mut screen = loaded();
    let apex = repository_id(1).to_string();
    chip(&mut screen, SkillChip::Repository, Some(&apex));
    assert_eq!(
        screen.badge().as_deref(),
        Some("1 to check"),
        "the last count, while reading"
    );
    narrowed_to(&mut screen, &["ot-plans"]);
    assert_eq!(worth_tab(&screen), Some(0));
    assert_eq!(screen.badge(), None);
}

#[test]
fn the_badge_follows_the_range() {
    let mut screen = loaded();
    chip(&mut screen, SkillChip::Agent, Some("claude"));
    narrowed_to(&mut screen, &["ot-plans", "flaky"]);
    assert_eq!(screen.badge().as_deref(), Some("1 to check"));
    let range = SkillRange::ALL[SkillRange::ALL.len() - 1];
    assert_ne!(range, SkillRange::ALL[0]);
    send(&mut screen, SkillLibraryInput::SetRange { range });
    assert_eq!(screen.badge().as_deref(), Some("1 to check"), "reading");
    // In the new range, flaky's calls went fine.
    narrowed_to(&mut screen, &["ot-plans"]);
    assert_eq!(worth_tab(&screen), Some(0));
    assert_eq!(screen.badge(), None);
}

#[test]
fn skills_without_calls_say_when_history_is_off_and_never_that_none_was_called() {
    use crate::usage_consent::HistorySwitches;
    let none = SkillUsageSummary {
        calls: 0,
        sessions: 0,
        skills: Vec::new(),
        last_scanned_at: None,
        ..usage()
    };
    let note = "Usage history is off for Claude Code. Turn it on in Settings › Agent CLIs.";
    let mut screen = opened();
    screen.set_history(HistorySwitches::of(&[("claude", false)]));
    answer(&mut screen, Ok(none.clone()));
    assert_eq!(view(&screen).inspector.message.as_deref(), Some(note));
    assert_eq!(
        row(&screen, "flaky").calls,
        SkillCallsView::Unavailable {
            message: "History off".to_owned()
        }
    );
    let tab = SkillLibraryTab::NeverCalled;
    send(&mut screen, SkillLibraryInput::SetTab { tab });
    assert_eq!(view(&screen).empty_message.as_deref(), Some(note));

    // One agent is read: the skills were not called by it.
    screen.set_history(HistorySwitches::of(&[("claude", false), ("codex", true)]));
    let message = view(&screen).inspector.message;
    assert_eq!(
        message,
        Some(format!("No calls in the last 30 days. {note}"))
    );

    // Calls read before history was turned off still count.
    let mut screen = loaded();
    screen.set_history(HistorySwitches::of(&[("claude", false)]));
    assert_eq!(view(&screen).inspector.message, None);
}
