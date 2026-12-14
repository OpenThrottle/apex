use ot_client::ProjectSummary;
use ot_client::domain::{ContextCreator, Project, Repository, UnixMillis, project_color_for};

use super::*;
use crate::client::FailureKind;

const NOW: i64 = 10 * 3_600_000;

fn repo(name: &str) -> Repository {
    Repository {
        id: RepositoryId::new_v7(),
        name: name.to_owned(),
        remote_url: None,
        default_branch: None,
        created_at: UnixMillis(1),
        updated_at: UnixMillis(1),
        archived_at: None,
    }
}

fn checkout(repository_id: RepositoryId, missing: bool) -> Checkout {
    Checkout {
        id: CheckoutId::new_v7(),
        repository_id,
        path: "/code/apex".to_owned(),
        kind: CheckoutKind::Primary,
        branch: None,
        display_name: "apex".to_owned(),
        foreign_skill_injection_enabled: false,
        managed: false,
        busy: false,
        created_at: UnixMillis(1),
        updated_at: UnixMillis(1),
        missing_since: missing.then_some(UnixMillis(2)),
    }
}

/// A project, the repository linked to it and its checkout.
struct World {
    project_id: ProjectId,
    repository_id: RepositoryId,
    catalog: Catalog,
    checkouts: Vec<Checkout>,
}

fn world() -> World {
    let apex = repo("apex");
    let project_id = ProjectId::new_v7();
    let mut catalog = Catalog::default();
    let repository_id = apex.id;
    catalog.update(crate::catalog::Event::Loaded {
        projects: vec![ProjectSummary {
            project: Project {
                id: project_id,
                name: "P".to_owned(),
                description: None,
                abbreviation: None,
                color: project_color_for("P"),
                avatar_version: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
            },
            repository_ids: vec![repository_id],
            plan_count: 0,
            activity: ot_client::PlanActivity::default(),
        }],
        repositories: vec![apex],
    });
    World {
        project_id,
        repository_id,
        catalog,
        checkouts: vec![checkout(repository_id, false)],
    }
}

impl World {
    fn item(&self, title: &str, kind: ContextKind, source: ContextSource) -> ContextItem {
        ContextItem {
            id: ContextItemId::new_v7(),
            project_id: self.project_id,
            kind,
            title: title.to_owned(),
            source,
            feeds_plans: true,
            created_by: ContextCreator::User,
            sort_order: 0,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        }
    }

    fn spec(&self, title: &str) -> ContextItem {
        self.item(title, ContextKind::Spec, authored("Body"))
    }

    /// The model online, with `items` listed.
    fn model(&self, items: &[&ContextItem]) -> ProjectContext {
        let mut model = ProjectContext::new(self.project_id);
        model.set_online(true);
        let effects = model.update(Event::Load, &self.checkouts);
        land(&mut model, &effects, items);
        model
    }

    fn input(&self, model: &mut ProjectContext, input: ContextInput) -> Vec<Effect> {
        model.update(
            Event::Input {
                input,
                repositories: vec![self.repository_id],
            },
            &self.checkouts,
        )
    }

    fn view(&self, model: &ProjectContext) -> ProjectContextView {
        model.view(&self.catalog, &self.checkouts, NOW)
    }

    fn row(&self, item: &ContextItem) -> ContextRowView {
        let model = self.model(&[item]);
        let view = self.view(&model);
        view.groups
            .into_iter()
            .flat_map(|g| g.rows)
            .next()
            .expect("a row")
    }

    fn sheet(&self, model: &ProjectContext) -> ContextSheetView {
        self.view(model).sheet.expect("the sheet")
    }
}

/// Answer the list read among `effects`.
fn land(model: &mut ProjectContext, effects: &[Effect], items: &[&ContextItem]) -> Vec<Effect> {
    let generation = effects
        .iter()
        .find_map(|e| match e {
            Effect::LoadProjectContext { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("a list read");
    model.update(
        Event::Loaded {
            generation,
            outcome: Ok(items.iter().map(|i| (*i).clone().into()).collect()),
        },
        &[],
    )
}

fn authored(body: &str) -> ContextSource {
    ContextSource::Authored {
        body: body.to_owned(),
        has_image: false,
    }
}

fn url(snapshot: Option<&str>) -> ContextSource {
    ContextSource::Url {
        url: "https://example.com/guide/".to_owned(),
        snapshot: snapshot.map(str::to_owned),
        fetched_at: snapshot.map(|_| UnixMillis(NOW - 2 * 3_600_000)),
        fetch_error: None,
    }
}

/// What varies between the threads below.
#[derive(Default)]
struct ThreadState {
    unsummarized: bool,
    stale: bool,
    deleted: bool,
    summarizing: bool,
    error: Option<&'static str>,
}

fn thread(state: &ThreadState) -> ContextSource {
    ContextSource::Thread {
        chat_id: ChatId::new_v7(),
        summary: (!state.unsummarized).then(|| "Summary".to_owned()),
        summarized_at: (!state.unsummarized).then_some(UnixMillis(NOW - 3_600_000)),
        stale: state.stale,
        source_deleted: state.deleted,
        summarizing: state.summarizing,
        summary_error: state.error.map(str::to_owned),
    }
}

fn labels(row: &ContextRowView) -> Vec<&str> {
    row.badges.iter().map(|b| b.label.as_str()).collect()
}

fn titles(view: &ProjectContextView, kind: ContextKind) -> Vec<&str> {
    view.groups
        .iter()
        .filter(|g| g.kind == kind)
        .flat_map(|g| &g.rows)
        .map(|r| r.title.as_str())
        .collect()
}

fn text(text: &str) -> String {
    text.to_owned()
}

/// The save among `effects`.
fn saved(effects: &[Effect]) -> (u64, ContextSave, ContextImageChange) {
    match effects {
        [
            Effect::SaveContextItem {
                seq, save, image, ..
            },
        ] => (*seq, (**save).clone(), image.clone()),
        other => panic!("expected a save: {other:?}"),
    }
}

fn created(effects: &[Effect]) -> NewContextItem {
    match saved(effects).1 {
        ContextSave::Create(item) => item,
        ContextSave::Update { .. } => panic!("expected a create"),
    }
}

/// A one pixel-ish PNG: the signature is what is checked.
fn png() -> Vec<u8> {
    b"\x89PNG\r\n\x1a\n0000".to_vec()
}

#[test]
fn items_are_grouped_by_kind_in_the_projects_order() {
    let w = world();
    let chat = w.item("Chat", ContextKind::Thread, thread(&ThreadState::default()));
    let (b, a) = (w.spec("B"), w.spec("A"));
    let design = w.item("Page", ContextKind::Design, authored("x"));
    let model = w.model(&[&chat, &b, &design, &a]);
    let view = w.view(&model);
    let groups: Vec<(&str, u32, &str)> = view
        .groups
        .iter()
        .map(|g| (g.label.as_str(), g.count, g.add_label.as_str()))
        .collect();
    assert_eq!(
        groups,
        [
            ("Specs", 2, "Add spec"),
            ("Designs", 1, "Add design"),
            ("Threads", 1, "Add thread")
        ]
    );
    assert_eq!(titles(&view, ContextKind::Spec), ["B", "A"]);
    assert_eq!(view.count, Some(4));
    // The first cannot go up nor the last down.
    let specs = &view.groups[0].rows;
    assert!(!specs[0].can_move_up && specs[0].can_move_down);
    assert!(specs[1].can_move_up && !specs[1].can_move_down);

    // An empty project still shows all three.
    let empty = w.view(&w.model(&[]));
    assert!(empty.groups.iter().all(|g| g.rows.is_empty()));
    assert_eq!(empty.groups.len(), 3);
}

#[test]
fn a_row_says_where_it_comes_from_and_what_state_it_is_in() {
    let w = world();
    let row = w.row(&w.item(
        "D",
        ContextKind::Design,
        ContextSource::Authored {
            body: String::new(),
            has_image: true,
        },
    ));
    assert_eq!(row.source_label, "Written here");
    assert_eq!((labels(&row), row.detail.as_deref()), (vec!["Image"], None));

    let row = w.row(&w.item("U", ContextKind::Spec, url(Some("text"))));
    assert_eq!(row.source_label, "Link");
    assert_eq!(
        row.detail.as_deref(),
        Some("example.com/guide · fetched 2 h ago")
    );
    assert!(row.badges.is_empty() && row.can_refresh);
    assert_eq!(row.refresh_label.as_deref(), Some("Refresh snapshot"));
    let row = w.row(&w.item("U", ContextKind::Spec, url(None)));
    assert_eq!(labels(&row), ["Not fetched"]);
    assert_eq!(row.problem, None);
}

#[test]
fn a_failed_fetch_shows_on_the_row_with_why() {
    let w = world();
    for snapshot in [None, Some("text")] {
        let mut source = url(snapshot);
        if let ContextSource::Url { fetch_error, .. } = &mut source {
            *fetch_error = Some("HTTP 503 Service Unavailable".to_owned());
        }
        let row = w.row(&w.item("U", ContextKind::Spec, source));
        assert_eq!(labels(&row), ["Fetch failed"]);
        assert_eq!(row.problem.as_deref(), Some("HTTP 503 Service Unavailable"));
        assert!(row.can_refresh);
    }
}

#[test]
fn an_agents_item_is_marked_and_the_users_is_not() {
    let w = world();
    let mine = w.spec("Mine");
    assert_eq!(w.row(&mine).added_by, None);
    let mut theirs = w.spec("Theirs");
    theirs.created_by = ContextCreator::Agent {
        plan_id: None,
        chat_id: Some(ChatId::new_v7()),
    };
    assert_eq!(w.row(&theirs).added_by.as_deref(), Some("Added by agent"));
}

#[test]
fn a_file_is_missing_without_its_repository() {
    let mut w = world();
    let file = |repository_id| ContextSource::RepoFile {
        repository_id,
        path: "docs/a.md".to_owned(),
    };
    let here = w.item("F", ContextKind::Spec, file(Some(w.repository_id)));
    let row = w.row(&here);
    assert_eq!(row.source_label, "File");
    assert_eq!(row.detail.as_deref(), Some("apex · docs/a.md"));
    assert!(row.badges.is_empty() && row.refresh_label.is_none());

    // Deleted, or not linked to the project.
    for repository in [None, Some(RepositoryId::new_v7())] {
        let row = w.row(&w.item("F", ContextKind::Spec, file(repository)));
        assert_eq!(labels(&row), ["Missing"]);
        assert_eq!(row.detail.as_deref(), Some("docs/a.md"));
    }
    // Its folder is gone.
    w.checkouts = vec![checkout(w.repository_id, true)];
    assert_eq!(labels(&w.row(&here)), ["Missing"]);
}

#[test]
fn a_thread_says_how_its_summary_stands() {
    let w = world();
    let row = |state: ThreadState| w.row(&w.item("T", ContextKind::Thread, thread(&state)));
    let fresh = row(ThreadState::default());
    assert!(fresh.badges.is_empty());
    assert_eq!(fresh.detail.as_deref(), Some("summarized 1 h ago"));
    assert_eq!(fresh.refresh_label.as_deref(), Some("Regenerate summary"));
    assert!(fresh.can_refresh && fresh.open.is_some());

    let stale = row(ThreadState {
        stale: true,
        ..ThreadState::default()
    });
    assert_eq!(labels(&stale), ["Stale"]);

    let deleted = row(ThreadState {
        deleted: true,
        stale: true,
        ..ThreadState::default()
    });
    assert_eq!(labels(&deleted), ["Source deleted"]);
    assert!(!deleted.can_refresh && deleted.open.is_none());

    let working = row(ThreadState {
        stale: true,
        summarizing: true,
        ..ThreadState::default()
    });
    assert_eq!(labels(&working), ["Summarizing…"]);
    assert!(working.can_cancel_refresh && !working.can_refresh);

    let failed = row(ThreadState {
        unsummarized: true,
        error: Some("no CLI"),
        ..ThreadState::default()
    });
    assert_eq!(labels(&failed), ["Summary failed"]);
    assert_eq!(failed.problem.as_deref(), Some("no CLI"));

    let none = row(ThreadState {
        unsummarized: true,
        ..ThreadState::default()
    });
    assert_eq!(labels(&none), ["No summary"]);
}

#[test]
fn a_toggle_shows_at_once_and_a_refusal_reads_the_list_again() {
    let w = world();
    let spec = w.spec("S");
    let mut model = w.model(&[&spec]);
    let effects = w.input(
        &mut model,
        ContextInput::SetItemFeedsPlans {
            item_id: spec.id.to_string(),
            on: false,
        },
    );
    let write = ContextWrite::SetFeedsPlans {
        id: spec.id,
        on: false,
    };
    assert_eq!(
        effects,
        [Effect::WriteProjectContext {
            project_id: w.project_id,
            write: write.clone()
        }]
    );
    assert!(!w.view(&model).groups[0].rows[0].feeds_plans);
    // Nothing is read while it is on its way, so nothing older can undo it.
    assert_eq!(model.update(Event::Load, &[]), []);

    let effects = model.update(
        Event::Wrote {
            write,
            outcome: Err(ClientFailure::new(FailureKind::Other, "no")),
        },
        &[],
    );
    assert!(matches!(effects[0], Effect::Toast(_)));
    land(&mut model, &effects, &[&spec]);
    assert!(w.view(&model).groups[0].rows[0].feeds_plans);
}

#[test]
fn a_list_read_before_a_write_does_not_undo_it() {
    let w = world();
    let spec = w.spec("S");
    let mut model = w.model(&[&spec]);
    let reading = model.update(Event::Load, &[]);
    w.input(
        &mut model,
        ContextInput::SetItemFeedsPlans {
            item_id: spec.id.to_string(),
            on: false,
        },
    );
    assert_eq!(land(&mut model, &reading, &[&spec]), []);
    assert!(!w.view(&model).groups[0].rows[0].feeds_plans);
}

#[test]
fn reads_that_overlap_become_one_more() {
    let w = world();
    let mut model = w.model(&[]);
    let first = model.update(Event::Load, &[]);
    assert_eq!(model.update(Event::Load, &[]), []);
    assert_eq!(model.update(Event::Load, &[]), []);
    let again = land(&mut model, &first, &[]);
    assert_eq!(again.len(), 1);
    assert_eq!(land(&mut model, &again, &[]), []);
}

/// The order a reorder among `effects` asks for.
fn order(effects: &[Effect]) -> Vec<ContextItemId> {
    match effects {
        [
            Effect::WriteProjectContext {
                write: ContextWrite::Reorder { ids },
                ..
            },
        ] => ids.clone(),
        other => panic!("expected a reorder: {other:?}"),
    }
}

#[test]
fn a_drag_reorders_within_a_kind_and_names_every_item() {
    let w = world();
    let (a, b, c) = (w.spec("A"), w.spec("B"), w.spec("C"));
    let design = w.item("D", ContextKind::Design, authored("x"));
    let items = [&a, &design, &b, &c];
    let move_to = |item: &ContextItem, before: Option<&ContextItem>| ContextInput::Move {
        item_id: item.id.to_string(),
        before: before.map(|b| b.id.to_string()),
    };

    let mut model = w.model(&items);
    let effects = w.input(&mut model, move_to(&c, Some(&a)));
    assert_eq!(order(&effects), [c.id, a.id, design.id, b.id]);
    assert_eq!(titles(&w.view(&model), ContextKind::Spec), ["C", "A", "B"]);

    // To the end of its kind.
    let mut model = w.model(&items);
    let effects = w.input(&mut model, move_to(&a, None));
    assert_eq!(order(&effects), [design.id, b.id, c.id, a.id]);

    // Nowhere: where it is, on itself, or among another kind.
    let mut model = w.model(&items);
    assert_eq!(w.input(&mut model, move_to(&b, Some(&c))), []);
    assert_eq!(w.input(&mut model, move_to(&c, None)), []);
    assert_eq!(w.input(&mut model, move_to(&a, Some(&a))), []);
    assert_eq!(w.input(&mut model, move_to(&a, Some(&design))), []);
    assert_eq!(w.input(&mut model, move_to(&design, None)), []);
}

#[test]
fn an_item_moves_one_place_at_a_time() {
    let w = world();
    let (a, b, c) = (w.spec("A"), w.spec("B"), w.spec("C"));
    let mut model = w.model(&[&a, &b, &c]);
    let mut step = |item: &ContextItem, direction| {
        w.input(
            &mut model,
            ContextInput::MoveBy {
                item_id: item.id.to_string(),
                direction,
            },
        )
    };
    assert_eq!(step(&a, StepDirection::Previous), []);
    assert_eq!(order(&step(&a, StepDirection::Next)), [b.id, a.id, c.id]);
    assert_eq!(order(&step(&a, StepDirection::Next)), [b.id, c.id, a.id]);
    assert_eq!(step(&a, StepDirection::Next), []);
    assert_eq!(
        order(&step(&c, StepDirection::Previous)),
        [c.id, b.id, a.id]
    );
}

#[test]
fn a_delete_asks_first() {
    let w = world();
    let spec = w.spec("S");
    let mut model = w.model(&[&spec]);
    let ask = ContextInput::AskDelete {
        item_id: spec.id.to_string(),
    };
    assert_eq!(w.input(&mut model, ask.clone()), []);
    let confirm = w.view(&model).delete_confirm.expect("confirm");
    assert_eq!(confirm.title, "Delete this spec?");
    w.input(&mut model, ContextInput::CancelDelete);
    assert!(w.view(&model).delete_confirm.is_none());
    assert_eq!(w.input(&mut model, ContextInput::ConfirmDelete), []);

    w.input(&mut model, ask);
    let effects = w.input(&mut model, ContextInput::ConfirmDelete);
    assert_eq!(
        effects,
        [Effect::WriteProjectContext {
            project_id: w.project_id,
            write: ContextWrite::Delete { id: spec.id }
        }]
    );
    assert_eq!(w.view(&model).count, Some(0));
}

#[test]
fn a_refresh_is_shown_until_it_ends_and_does_not_hold_up_the_list() {
    let w = world();
    let page = w.item("U", ContextKind::Spec, url(None));
    let mut model = w.model(&[&page]);
    let refresh = ContextInput::Refresh {
        item_id: page.id.to_string(),
    };
    assert_eq!(w.input(&mut model, refresh.clone()).len(), 1);
    assert_eq!(w.input(&mut model, refresh), [], "once at a time");
    let row = &w.view(&model).groups[0].rows[0];
    assert_eq!(labels(row), ["Fetching…"]);
    assert_eq!(model.update(Event::Load, &[]).len(), 1);
    model.update(
        Event::Wrote {
            write: ContextWrite::Refresh { id: page.id },
            outcome: Ok(()),
        },
        &[],
    );
    assert_eq!(labels(&w.view(&model).groups[0].rows[0]), ["Not fetched"]);

    // A source that keeps no copy has nothing to refresh.
    let spec = w.spec("S");
    let mut model = w.model(&[&spec]);
    let effects = w.input(
        &mut model,
        ContextInput::Refresh {
            item_id: spec.id.to_string(),
        },
    );
    assert_eq!(effects, []);
}

#[test]
fn a_written_spec_is_added() {
    let w = world();
    let mut model = w.model(&[]);
    w.input(
        &mut model,
        ContextInput::OpenAdd {
            kind: ContextKind::Spec,
        },
    );
    let sheet = w.sheet(&model);
    assert_eq!(sheet.heading, "Add a spec");
    assert_eq!(sheet.source, ContextSourceKind::Authored);
    assert_eq!(sheet.sources.len(), 3);
    assert_eq!(
        sheet.save_disabled_reason.as_deref(),
        Some("Write something")
    );
    assert_eq!(w.input(&mut model, ContextInput::Save), []);
    w.input(&mut model, ContextInput::SetBody { text: text("# Go") });
    assert_eq!(
        w.sheet(&model).save_disabled_reason.as_deref(),
        Some("Give it a title")
    );
    w.input(&mut model, ContextInput::SetTitle { text: text(" Go ") });
    w.input(&mut model, ContextInput::SetFeedsPlans { on: false });
    let effects = w.input(&mut model, ContextInput::Save);
    let item = created(&effects);
    assert_eq!(
        item,
        NewContextItem {
            project_id: w.project_id,
            kind: ContextKind::Spec,
            title: text("Go"),
            source: NewContextSource::Authored { body: text("# Go") },
            feeds_plans: false,
        }
    );
    assert!(w.sheet(&model).saving);
    assert_eq!(w.input(&mut model, ContextInput::Save), [], "once");

    // A refusal keeps the sheet and says why.
    let seq = saved(&effects).0;
    model.update(
        Event::Saved {
            seq,
            outcome: Err(ClientFailure::new(FailureKind::Invalid, "body: no")),
        },
        &[],
    );
    let sheet = w.sheet(&model);
    assert_eq!(sheet.error.as_deref(), Some("body: no"));
    assert!(sheet.can_save);
    // The next try closes it and lists again.
    w.input(&mut model, ContextInput::Save);
    let effects = model.update(
        Event::Saved {
            seq,
            outcome: Ok((Box::new(w.spec("Go")), None)),
        },
        &[],
    );
    assert!(w.view(&model).sheet.is_none());
    assert!(matches!(effects[..], [Effect::LoadProjectContext { .. }]));
}

#[test]
fn a_design_can_be_only_a_picture() {
    let w = world();
    let mut model = w.model(&[]);
    w.input(
        &mut model,
        ContextInput::OpenAdd {
            kind: ContextKind::Design,
        },
    );
    w.input(&mut model, ContextInput::SetTitle { text: text("Page") });
    assert!(!w.sheet(&model).can_save);
    w.input(
        &mut model,
        ContextInput::SetImage {
            bytes: b"GIF89a".to_vec(),
        },
    );
    assert_eq!(
        w.sheet(&model).error.as_deref(),
        Some("Use a PNG, JPEG or WebP picture")
    );
    w.input(&mut model, ContextInput::SetImage { bytes: png() });
    let sheet = w.sheet(&model);
    assert!(sheet.can_save && sheet.image_pending && sheet.error.is_none());
    let effects = w.input(&mut model, ContextInput::Save);
    let (seq, _, image) = saved(&effects);
    assert_eq!(image, ContextImageChange::Set(png()));

    // The design is saved though its picture was not.
    let effects = model.update(
        Event::Saved {
            seq,
            outcome: Ok((
                Box::new(w.spec("Page")),
                Some(ClientFailure::new(FailureKind::Invalid, "image: no")),
            )),
        },
        &[],
    );
    assert!(w.view(&model).sheet.is_none());
    assert!(effects.iter().any(|e| matches!(e, Effect::Toast(_))));

    // A spec takes no picture.
    w.input(
        &mut model,
        ContextInput::OpenAdd {
            kind: ContextKind::Spec,
        },
    );
    w.input(&mut model, ContextInput::SetImage { bytes: png() });
    assert!(!w.sheet(&model).image_pending);
}

#[test]
fn a_file_is_picked_from_the_projects_repository() {
    let w = world();
    let mut model = w.model(&[]);
    w.input(
        &mut model,
        ContextInput::OpenAdd {
            kind: ContextKind::Spec,
        },
    );
    w.input(
        &mut model,
        ContextInput::SetSource {
            source: ContextSourceKind::RepoFile,
        },
    );
    let sheet = w.sheet(&model);
    // The project's only repository is picked already.
    assert_eq!(
        sheet.repository_id.as_deref(),
        Some(w.repository_id.to_string().as_str())
    );
    assert_eq!(sheet.repositories.len(), 1);
    let effects = w.input(&mut model, ContextInput::SetPath { text: text("spec") });
    let generation = match &effects[..] {
        [
            Effect::SearchContextFiles {
                checkout_id,
                query,
                generation,
                ..
            },
        ] => {
            assert_eq!(*checkout_id, w.checkouts[0].id);
            assert_eq!(query, "spec");
            *generation
        }
        other => panic!("expected a search: {other:?}"),
    };
    let found = |generation| Event::FilesFound {
        generation,
        paths: vec![text("docs/spec.md")],
    };
    model.update(found(generation - 1), &[]);
    assert!(w.sheet(&model).path_matches.is_empty(), "an older answer");
    model.update(found(generation), &[]);
    assert_eq!(w.sheet(&model).path_matches, ["docs/spec.md"]);

    let before = w.sheet(&model).path_epoch;
    w.input(
        &mut model,
        ContextInput::PickPath {
            path: text("docs/spec.md"),
        },
    );
    model.update(found(generation), &[]);
    let sheet = w.sheet(&model);
    assert!(sheet.path_matches.is_empty());
    assert_ne!(sheet.path_epoch, before, "the field shows the pick");
    // Untitled, it takes the file's name.
    assert_eq!(sheet.name_placeholder, "spec.md");
    let item = created(&w.input(&mut model, ContextInput::Save));
    assert_eq!(item.title, "spec.md");
    assert_eq!(
        item.source,
        NewContextSource::RepoFile {
            repository_id: w.repository_id,
            path: text("docs/spec.md")
        }
    );
}

#[test]
fn a_path_out_of_the_repository_cannot_be_saved() {
    let w = world();
    let mut model = w.model(&[]);
    for input in [
        ContextInput::OpenAdd {
            kind: ContextKind::Spec,
        },
        ContextInput::SetSource {
            source: ContextSourceKind::RepoFile,
        },
        ContextInput::SetPath {
            text: text("../secret"),
        },
    ] {
        w.input(&mut model, input);
    }
    assert_eq!(
        w.sheet(&model).save_disabled_reason.as_deref(),
        Some("Use a path inside the repository, such as docs/spec.md")
    );
}

#[test]
fn a_web_page_is_read_when_it_is_saved() {
    let w = world();
    let mut model = w.model(&[]);
    for input in [
        ContextInput::OpenAdd {
            kind: ContextKind::Design,
        },
        ContextInput::SetSource {
            source: ContextSourceKind::Url,
        },
        ContextInput::SetUrl {
            text: text("example.com"),
        },
    ] {
        w.input(&mut model, input);
    }
    assert_eq!(
        w.sheet(&model).save_disabled_reason.as_deref(),
        Some("Use an http or https address")
    );
    w.input(
        &mut model,
        ContextInput::SetUrl {
            text: text("https://example.com/guide/"),
        },
    );
    assert_eq!(
        w.sheet(&model).url_status.as_deref(),
        Some("The page is read when you save")
    );
    let effects = w.input(&mut model, ContextInput::Save);
    assert_eq!(created(&effects).title, "example.com/guide");
    assert_eq!(
        w.sheet(&model).url_status.as_deref(),
        Some("Fetching the page…")
    );
    // Saved without its text: the user is told.
    let effects = model.update(
        Event::Saved {
            seq: saved(&effects).0,
            outcome: Ok((Box::new(w.item("U", ContextKind::Design, url(None))), None)),
        },
        &[],
    );
    assert!(effects.iter().any(|e| matches!(e, Effect::Toast(_))));
}

#[test]
fn a_thread_is_picked_from_those_not_added_yet() {
    let w = world();
    let added = w.item("Old", ContextKind::Thread, thread(&ThreadState::default()));
    let ContextSource::Thread {
        chat_id: added_chat,
        ..
    } = added.source
    else {
        panic!("a thread");
    };
    let mut model = w.model(&[&added]);
    let effects = w.input(
        &mut model,
        ContextInput::OpenAdd {
            kind: ContextKind::Thread,
        },
    );
    assert!(w.sheet(&model).sources.is_empty());
    assert_eq!(
        w.sheet(&model).chats_label.as_deref(),
        Some("Loading threads…")
    );
    let [Effect::SearchContextChats { generation, .. }] = effects[..] else {
        panic!("expected a search: {effects:?}");
    };
    let chat_id = ChatId::new_v7();
    model.update(
        Event::ChatsFound {
            generation,
            outcome: Ok(vec![(added_chat, text("Old")), (chat_id, text("New"))]),
        },
        &[],
    );
    let sheet = w.sheet(&model);
    let choices: Vec<&str> = sheet.chats.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(choices, ["New"]);
    assert_eq!(
        sheet.save_disabled_reason.as_deref(),
        Some("Choose a thread")
    );
    w.input(
        &mut model,
        ContextInput::PickChat {
            chat_id: chat_id.to_string(),
        },
    );
    assert!(w.sheet(&model).chats[0].selected);
    let item = created(&w.input(&mut model, ContextInput::Save));
    assert_eq!(item.title, "New");
    assert_eq!(item.source, NewContextSource::Thread { chat_id });
}

/// Open `item` for editing and hand the sheet its text.
fn edit(w: &World, model: &mut ProjectContext, item: &ContextItem) {
    let effects = w.input(
        model,
        ContextInput::OpenEdit {
            item_id: item.id.to_string(),
        },
    );
    let [Effect::LoadContextItem { seq, .. }] = effects[..] else {
        panic!("expected a read: {effects:?}");
    };
    assert!(w.sheet(model).loading && !w.sheet(model).can_save);
    model.update(
        Event::ItemLoaded {
            seq,
            outcome: Ok(Some(Box::new(item.clone()))),
        },
        &[],
    );
}

#[test]
fn an_edit_writes_only_what_changed() {
    let w = world();
    let spec = w.spec("S");
    let mut model = w.model(&[&spec]);
    edit(&w, &mut model, &spec);
    let sheet = w.sheet(&model);
    assert_eq!(
        (
            sheet.heading.as_str(),
            sheet.name.as_str(),
            sheet.body.as_str()
        ),
        ("Edit spec", "S", "Body")
    );
    assert!(sheet.sources.is_empty(), "an item keeps its source");
    // Nothing changed: it only closes.
    assert_eq!(w.input(&mut model, ContextInput::Save), []);
    assert!(w.view(&model).sheet.is_none());

    edit(&w, &mut model, &spec);
    w.input(&mut model, ContextInput::SetBody { text: text("New") });
    let (_, save, image) = saved(&w.input(&mut model, ContextInput::Save));
    assert_eq!(
        save,
        ContextSave::Update {
            id: spec.id,
            patch: Some(ContextItemPatch {
                body: Patch::Set(text("New")),
                ..ContextItemPatch::default()
            })
        }
    );
    assert_eq!(image, ContextImageChange::Keep);
}

#[test]
fn a_threads_summary_is_edited_by_hand() {
    let w = world();
    let item = w.item("T", ContextKind::Thread, thread(&ThreadState::default()));
    let mut model = w.model(&[&item]);
    edit(&w, &mut model, &item);
    let sheet = w.sheet(&model);
    assert!(sheet.shows_summary);
    assert_eq!(sheet.body, "Summary");
    // Too long a one is refused here.
    w.input(
        &mut model,
        ContextInput::SetBody {
            text: "x".repeat(17 * 1024),
        },
    );
    assert_eq!(
        w.sheet(&model).save_disabled_reason.as_deref(),
        Some("That is too long: at most 16 KB")
    );
    w.input(&mut model, ContextInput::SetBody { text: text(" ") });
    let (_, save, _) = saved(&w.input(&mut model, ContextInput::Save));
    assert_eq!(
        save,
        ContextSave::Update {
            id: item.id,
            patch: Some(ContextItemPatch {
                summary: Patch::Clear,
                ..ContextItemPatch::default()
            })
        }
    );
}

#[test]
fn a_designs_picture_is_removed_on_save() {
    let w = world();
    let item = w.item(
        "D",
        ContextKind::Design,
        ContextSource::Authored {
            body: text("Caption"),
            has_image: true,
        },
    );
    let mut model = w.model(&[&item]);
    edit(&w, &mut model, &item);
    assert!(w.sheet(&model).can_remove_image);
    w.input(&mut model, ContextInput::RemoveImage);
    assert!(!w.sheet(&model).can_remove_image);
    let (_, save, image) = saved(&w.input(&mut model, ContextInput::Save));
    assert!(matches!(save, ContextSave::Update { patch: None, .. }));
    assert_eq!(image, ContextImageChange::Remove);
}

#[test]
fn an_item_gone_before_it_opens_closes_the_sheet() {
    let w = world();
    let spec = w.spec("S");
    let mut model = w.model(&[&spec]);
    let effects = w.input(
        &mut model,
        ContextInput::OpenEdit {
            item_id: spec.id.to_string(),
        },
    );
    let [Effect::LoadContextItem { seq, .. }] = effects[..] else {
        panic!("expected a read");
    };
    let effects = model.update(
        Event::ItemLoaded {
            seq,
            outcome: Ok(None),
        },
        &[],
    );
    assert!(w.view(&model).sheet.is_none());
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::LoadProjectContext { .. }))
    );
}

#[test]
fn a_chat_that_moves_on_rereads_only_a_project_that_uses_it() {
    let w = world();
    let item = w.item("T", ContextKind::Thread, thread(&ThreadState::default()));
    let ContextSource::Thread { chat_id, .. } = item.source else {
        panic!("a thread");
    };
    let mut model = w.model(&[&item]);
    let other = ChatId::new_v7();
    assert_eq!(model.update(Event::ChatChanged { chat_id: other }, &[]), []);
    assert_eq!(model.update(Event::ChatChanged { chat_id }, &[]).len(), 1);
}

#[test]
fn offline_changes_nothing_and_keeps_what_was_typed() {
    let w = world();
    let spec = w.spec("S");
    let mut model = w.model(&[&spec]);
    w.input(
        &mut model,
        ContextInput::OpenAdd {
            kind: ContextKind::Spec,
        },
    );
    w.input(
        &mut model,
        ContextInput::SetBody {
            text: text("Draft"),
        },
    );
    model.set_online(false);
    let view = w.view(&model);
    assert!(!view.can_add && !view.groups[0].rows[0].can_edit);
    let sheet = view.sheet.expect("the sheet");
    assert_eq!(sheet.body, "Draft");
    assert_eq!(sheet.save_disabled_reason.as_deref(), Some(OFFLINE_REASON));
    for input in [
        ContextInput::Save,
        ContextInput::SetItemFeedsPlans {
            item_id: spec.id.to_string(),
            on: false,
        },
        ContextInput::Refresh {
            item_id: spec.id.to_string(),
        },
    ] {
        assert_eq!(w.input(&mut model, input), []);
    }
}

#[test]
fn the_attach_dialog_adds_the_thread_to_the_picked_project() {
    let w = world();
    let chat_id = ChatId::new_v7();
    let mut dialog = ContextAttach::new(chat_id, text("Fix login"));
    // The only project is picked already.
    let view = dialog.view(&w.catalog, true);
    assert!(view.can_confirm && view.projects[0].selected);
    assert!(!dialog.view(&w.catalog, false).can_confirm);
    assert_eq!(dialog.confirm(&w.catalog, false), []);
    let effects = dialog.confirm(&w.catalog, true);
    assert_eq!(
        effects,
        [Effect::AttachContextThread {
            item: Box::new(NewContextItem {
                project_id: w.project_id,
                kind: ContextKind::Thread,
                title: text("Fix login"),
                source: NewContextSource::Thread { chat_id },
                feeds_plans: true,
            })
        }]
    );
    assert_eq!(dialog.confirm(&w.catalog, true), [], "once");
    dialog.failed(&ClientFailure::new(FailureKind::Other, "no"));
    let view = dialog.view(&w.catalog, true);
    assert_eq!(view.error.as_deref(), Some("no"));
    assert!(view.can_confirm);

    // Several projects: one must be picked.
    let none = ContextAttach::new(chat_id, text("x"));
    let view = none.view(&Catalog::default(), true);
    assert!(!view.can_confirm && view.empty_message.is_some());
}

#[test]
fn a_dropped_image_opens_the_design_sheet_and_any_other_file_is_refused() {
    let f = |n: &str, m: &str| (n.to_owned(), m.to_owned());
    assert_eq!(
        context_drop(&[f("a.png", "image/png")]),
        ContextDrop::Design
    );
    assert_eq!(context_drop(&[f("A.JPG", "")]), ContextDrop::Design);
    assert_eq!(
        context_drop(&[f("a.pdf", "application/pdf")]),
        ContextDrop::Refuse(CONTEXT_DROP_ONLY_IMAGES)
    );
    assert_eq!(
        context_drop(&[f("a.png", "text/plain")]),
        ContextDrop::Refuse(CONTEXT_DROP_ONLY_IMAGES)
    );
    assert_eq!(
        context_drop(&[]),
        ContextDrop::Refuse(CONTEXT_DROP_ONLY_IMAGES)
    );
}
