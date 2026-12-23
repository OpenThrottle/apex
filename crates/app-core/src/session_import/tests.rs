//! The Settings › Import picker's model.

use ot_client::domain::UnixMillis;
use ot_client::{SessionImportSkip, SessionImportSourceCount};

use super::*;

fn row(path: &str, sessions: u32, preselected: bool) -> SessionImportRow {
    SessionImportRow {
        kind: SessionImportRowKind::Repository,
        path: path.to_owned(),
        repository_name: path.rsplit('/').next().map(str::to_owned),
        registered: true,
        sources: vec![
            SessionImportSourceCount {
                source: "claude".to_owned(),
                sessions: sessions - 1,
            },
            SessionImportSourceCount {
                source: "codex".to_owned(),
                sessions: 1,
            },
        ],
        sessions,
        new_sessions: sessions,
        resumable: sessions,
        history_only: 0,
        subfolder: 0,
        recent: if preselected { 3 } else { 0 },
        last_active: Some(UnixMillis(1_000)),
        preselected,
    }
}

fn gone(path: &str) -> SessionImportRow {
    SessionImportRow {
        kind: SessionImportRowKind::Missing,
        registered: false,
        repository_name: None,
        resumable: 0,
        history_only: 2,
        preselected: false,
        ..row(path, 2, false)
    }
}

fn scan() -> SessionImportScan {
    SessionImportScan {
        rows: vec![row("/w/apex", 10, true), row("/w/old", 2, false)],
        missing: vec![gone("/w/gone")],
        unimported: 14,
        has_unimported: true,
        ..SessionImportScan::default()
    }
}

fn driver(id: &str, name: &str) -> DriverCapabilities {
    DriverCapabilities {
        id: id.to_owned(),
        name: name.to_owned(),
        models: Vec::new(),
        efforts: Vec::new(),
        default_effort: String::new(),
        access_modes: Vec::new(),
        max_targets: 1,
        target_required: false,
        fork: false,
        permission_prompts: false,
        steer: false,
        native_compact: false,
        allowed_commands: false,
        hide_skills: false,
        no_tools: false,
        mcp: false,
        images: false,
        native_subagents: false,
    }
}

fn model() -> SessionImport {
    let mut model = SessionImport::new();
    model.set_online(true);
    model.update(Event::Scanned(Box::new(scan())), true);
    model
}

fn progress(state: SessionImportState, read: u32) -> SessionImportProgress {
    SessionImportProgress {
        state,
        total: 10,
        read,
        imported: read,
        ..SessionImportProgress::default()
    }
}

#[test]
fn preselected_rows_are_ticked_and_the_header_counts_them() {
    let view = model().view(&[]);
    assert_eq!(view.header, "Import 10 sessions from 1 repository");
    assert_eq!(view.rows.len(), 1, "only the pre-selected row is listed");
    assert!(view.rows[0].ticked);
    assert!(view.missing_heading.is_none(), "missing rows wait for All");
    assert!(view.can_import);
}

#[test]
fn all_lists_every_row_and_the_missing_group_unticked() {
    let mut model = model();
    model.update(
        Event::Input(SessionImportInput::ModeChanged { all: true }),
        true,
    );
    let view = model.view(&[]);
    assert_eq!(view.rows.len(), 2);
    assert!(!view.rows[1].ticked);
    assert_eq!(
        view.missing_heading.as_deref(),
        Some("Folders no longer on this Mac (1)")
    );
    assert!(!view.missing_open && view.missing.len() == 1 && !view.missing[0].ticked);
    model.update(
        Event::Input(SessionImportInput::ToggleRow {
            path: "/w/old".to_owned(),
        }),
        true,
    );
    assert_eq!(
        model.view(&[]).header,
        "Import 12 sessions from 2 repositories"
    );
}

#[test]
fn search_matches_path_or_repository_name() {
    let mut model = model();
    model.update(
        Event::Input(SessionImportInput::ModeChanged { all: true }),
        true,
    );
    model.update(
        Event::Input(SessionImportInput::SearchChanged {
            text: "OLD".to_owned(),
        }),
        true,
    );
    let view = model.view(&[]);
    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].path, "/w/old");
}

#[test]
fn sources_are_named_from_the_driver_list_and_fall_back_to_the_id() {
    let view = model().view(&[]);
    assert_eq!(view.rows[0].sources[0].name, "claude");
    let drivers = [driver("claude", "Claude Code"), driver("codex", "Codex")];
    let view = model().view(&drivers);
    assert_eq!(view.rows[0].sources[0].name, "Claude Code");
    assert_eq!(view.rows[0].sources[1].name, "Codex");
}

#[test]
fn start_sends_the_ticked_rows_and_polls_until_it_is_done() {
    let mut model = model();
    let effects = model.update(Event::Input(SessionImportInput::Start), true);
    assert_eq!(
        effects,
        [
            Effect::StartSessionImport {
                folders: vec!["/w/apex".to_owned()]
            },
            Effect::DismissSessionImportCard
        ]
    );
    assert!(model.card(&[driver("claude", "Claude Code")]).is_none());
    assert!(!model.view(&[]).can_import);

    let effects = model.update(
        Event::Progress(Box::new(progress(SessionImportState::Running, 4))),
        true,
    );
    assert_eq!(effects, [Effect::PollSessionImport { delay: POLL }]);
    let view = model.view(&[]);
    let shown = view.progress.expect("progress");
    assert!(shown.running && shown.can_cancel);
    assert_eq!(shown.label, "Reading sessions: 4 of 10");
    assert_eq!(shown.percent, 40);

    let effects = model.update(
        Event::Progress(Box::new(progress(SessionImportState::Done, 10))),
        true,
    );
    assert_eq!(effects, [Effect::LoadSessionImportScan]);
    assert_eq!(
        model.view(&[]).progress.expect("done").result.as_deref(),
        Some("Imported 10 chats.")
    );
}

#[test]
fn a_toast_follows_the_import_once_the_page_is_left() {
    let mut model = model();
    model.update(Event::Input(SessionImportInput::Start), true);
    let effects = model.update(
        Event::Progress(Box::new(progress(SessionImportState::Running, 3))),
        false,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::Toast(_), Effect::PollSessionImport { .. }]
    ));
    let effects = model.update(
        Event::Progress(Box::new(progress(SessionImportState::Done, 10))),
        false,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::LoadSessionImportScan, Effect::Toast(_)]
    ));
}

#[test]
fn cancel_only_works_while_it_runs_and_rows_lock() {
    let mut model = model();
    assert!(
        model
            .update(Event::Input(SessionImportInput::Cancel), true)
            .is_empty()
    );
    model.update(
        Event::Progress(Box::new(progress(SessionImportState::Running, 1))),
        true,
    );
    assert_eq!(
        model.update(Event::Input(SessionImportInput::Cancel), true),
        [Effect::CancelSessionImport]
    );
    assert!(
        model
            .update(
                Event::Input(SessionImportInput::ToggleRow {
                    path: "/w/apex".to_owned()
                }),
                true
            )
            .is_empty()
    );
    assert!(model.view(&[]).rows[0].ticked, "still ticked while it runs");
}

#[test]
fn indexing_and_skips_show_in_the_progress() {
    let mut model = model();
    let mut done = progress(SessionImportState::Done, 10);
    done.indexing = 7;
    done.skipped = vec![SessionImportSkip {
        reason: "continued in apex".to_owned(),
        sessions: 1,
    }];
    model.update(Event::Progress(Box::new(done)), true);
    let view = model.view(&[]).progress.expect("progress");
    assert_eq!(
        view.indexing_label.as_deref(),
        Some("Indexing 7 chats for search")
    );
}

#[test]
fn the_card_shows_once_and_dismissal_is_kept() {
    let mut model = model();
    let drivers = [driver("claude", "Claude Code"), driver("codex", "Codex")];
    assert!(model.card(&[]).is_none(), "waits for the driver list");
    let card = model.card(&drivers).expect("card");
    assert_eq!(
        card.message,
        "Found 14 sessions from Claude Code and Codex in 3 folders."
    );
    assert_eq!(
        model.update(Event::Input(SessionImportInput::DismissCard), false),
        [Effect::DismissSessionImportCard]
    );
    assert!(model.card(&drivers).is_none());
    // otd's own record hides it in a later run too.
    let mut later = SessionImport::new();
    later.update(
        Event::Scanned(Box::new(SessionImportScan {
            card_dismissed: true,
            ..scan()
        })),
        false,
    );
    assert!(later.card(&drivers).is_none());
    // and nothing left to import hides it.
    let mut none = SessionImport::new();
    none.update(
        Event::Scanned(Box::new(SessionImportScan {
            has_unimported: false,
            ..scan()
        })),
        false,
    );
    assert!(none.card(&drivers).is_none());
}

#[test]
fn the_card_is_checked_once_per_run_and_never_offline() {
    let mut model = SessionImport::new();
    assert!(model.card_check().is_empty());
    model.set_online(true);
    assert_eq!(
        model.card_check(),
        [Effect::LoadSessionImportScan, Effect::LoadAgents]
    );
    assert!(model.card_check().is_empty());
}
