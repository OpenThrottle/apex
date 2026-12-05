//! Projects and repositories: the project list, detail and editor, and the repository list and
//! detail. Badges come from the model; nothing here decides anything.

use dioxus::prelude::*;
use ot_app_core::{
    AvatarState, Intent, ProjectDetailView, ProjectEditorView, ProjectsView, RepositoriesView,
    RepositoryDetailView,
};

use crate::avatar;
use crate::badge::{Badge, BadgeSize};
use crate::common::{ActionButton, ConfirmButton, Empty, Icon, Pill, seed, send};
use crate::plans::PlanRow;
use crate::project_folders::ProjectFolders;
use crate::repository_sheets::{AddMenu, AddSheet, EmptyActions, PublishButton};
use crate::shell::ScreenBanner;

/// A folder: the leading glyph of a repository row.
const ICON_REPOSITORY: &str =
    "M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z";

#[component]
pub fn ProjectsScreen(view: ProjectsView) -> Element {
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "actions",
                ActionButton {
                    label: "New project",
                    primary: true,
                    enabled: view.can_create,
                    reason: view.create_disabled_reason.clone(),
                    onclick: move |()| send(Intent::OpenProjectEditor { project_id: None, seed: seed() }),
                }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            } else {
                ul { class: "card list",
                    for row in view.rows.iter() {
                        {
                            let id = row.id.clone();
                            rsx! {
                                li { key: "{row.id}",
                                    button { class: "row", onclick: move |_| send(Intent::OpenProject { project_id: id.clone() }),
                                        Badge { badge: row.badge.clone(), size: BadgeSize::Medium }
                                        div { class: "row-main",
                                            div { class: "row-title", "{row.name}" }
                                            if let Some(description) = &row.description {
                                                div { class: "row-sub clamp", "{description}" }
                                            }
                                            div { class: "row-sub", "{row.repositories_label} · {row.plans_label}" }
                                        }
                                        div { class: "row-trailing", "›" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn ProjectDetailScreen(view: ProjectDetailView) -> Element {
    let project_id = view.project_id.clone();
    let mut link_choice = use_signal(String::new);
    // The first choice stands until another is picked; the list can change under the signal.
    let chosen = {
        let picked = link_choice();
        view.linkable_repositories
            .iter()
            .find(|repo| repo.id == picked)
            .or_else(|| view.linkable_repositories.first())
            .map(|repo| repo.id.clone())
    };
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            section { class: "card pad",
                div { class: "title-row",
                    Badge { badge: view.badge.clone(), size: BadgeSize::Large }
                    h2 { class: "h2", "{view.name}" }
                    if view.working || view.loading {
                        span { class: "spinner", "Working…" }
                    }
                }
                if let Some(description) = &view.description {
                    p { class: "para pre", "{description}" }
                }
                div { class: "actions",
                    ActionButton {
                        label: "Edit",
                        enabled: view.can_edit,
                        reason: view.edit_disabled_reason.clone(),
                        onclick: {
                            let project_id = project_id.clone();
                            move |()| send(Intent::OpenProjectEditor { project_id: Some(project_id.clone()), seed: seed() })
                        },
                    }
                    ConfirmButton {
                        label: "Delete project",
                        prompt: "Delete this project? Its plans stay, without a project.",
                        confirm_label: "Delete",
                        enabled: view.can_delete,
                        reason: view.delete_disabled_reason.clone(),
                        onconfirm: move |()| send(Intent::DeleteProject),
                    }
                }
            }
            ProjectFolders { view: view.folders.clone() }
            h3 { class: "section", "Repositories" }
            if view.repositories.is_empty() {
                Empty { text: "No repositories are linked yet" }
            } else {
                ul { class: "card list",
                    for repo in view.repositories.iter() {
                        {
                            let open_id = repo.id.clone();
                            let unlink_id = repo.id.clone();
                            rsx! {
                                li { key: "{repo.id}", class: "row compact split",
                                    button {
                                        class: "row-open",
                                        onclick: move |_| send(Intent::OpenRepository { repository_id: open_id.clone() }),
                                        div { class: "row-title",
                                            "{repo.name}"
                                            if repo.archived {
                                                span { class: "tag", "Archived" }
                                            }
                                            if let Some(missing) = &repo.missing_label {
                                                span { class: "tag missing", "{missing}" }
                                            }
                                        }
                                        if let Some(url) = &repo.remote_url {
                                            div { class: "row-sub", "{url}" }
                                        }
                                    }
                                    ConfirmButton {
                                        label: "Unlink",
                                        prompt: "Unlink this repository from the project?",
                                        confirm_label: "Unlink",
                                        enabled: repo.can_unlink,
                                        reason: repo.unlink_disabled_reason.clone(),
                                        onconfirm: move |()| send(Intent::UnlinkRepository { repository_id: unlink_id.clone() }),
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "link-row",
                if view.linkable_repositories.is_empty() {
                    if !view.can_link && let Some(reason) = &view.link_disabled_reason {
                        div { class: "caption", "{reason}" }
                    }
                } else {
                    select {
                        class: "field picker",
                        aria_label: "Repository to link",
                        disabled: !view.can_link,
                        title: view.link_disabled_reason.clone().unwrap_or_default(),
                        value: chosen.clone().unwrap_or_default(),
                        onchange: move |e| link_choice.set(e.value()),
                        for repo in view.linkable_repositories.iter() {
                            option { key: "{repo.id}", value: "{repo.id}", selected: chosen.as_deref() == Some(repo.id.as_str()), "{repo.name}" }
                        }
                    }
                    button {
                        class: "btn",
                        disabled: !view.can_link || chosen.is_none(),
                        title: if view.can_link { String::new() } else { view.link_disabled_reason.clone().unwrap_or_default() },
                        onclick: move |_| {
                            if let Some(id) = chosen.clone() {
                                send(Intent::LinkRepository { repository_id: id });
                            }
                        },
                        "Link repository"
                    }
                    if !view.can_link && let Some(reason) = &view.link_disabled_reason {
                        div { class: "caption", "{reason}" }
                    }
                }
            }
            h3 { class: "section", "{view.plans_label}" }
            if view.plans.is_empty() {
                Empty { text: "No plans in this project yet" }
            } else {
                ul { class: "card list",
                    for row in view.plans.iter() {
                        li { key: "{row.id}", PlanRow { row: row.clone() } }
                    }
                }
            }
        }
    }
}

#[component]
pub fn ProjectEditorScreen(view: ProjectEditorView) -> Element {
    // A picture picked here and not saved yet: the model does not hold pixels, this view does.
    let mut preview = use_signal(|| None::<String>);
    let mut note = use_signal(|| None::<String>);
    // Bumped when a swatch or shuffle changes the colour, so the hex field shows it again.
    let mut colour_epoch = use_signal(|| 0_u32);
    let shown_preview = if view.avatar == AvatarState::Pending {
        preview()
    } else {
        None
    };
    let avatar_error = note().or_else(|| view.avatar_error.clone());
    rsx! {
        div { class: "screen",
            section { class: "card pad form",
                div { class: "preview",
                    Badge { badge: view.badge.clone(), size: BadgeSize::Large, preview: shown_preview }
                    div { class: "preview-name",
                        if view.name.trim().is_empty() {
                            span { class: "muted", "Untitled project" }
                        } else {
                            "{view.name}"
                        }
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "Name" }
                    input {
                        class: "field",
                        // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                        initial_value: "{view.name}",
                        autofocus: view.is_new,
                        oninput: move |e| send(Intent::SetProjectName { name: e.value() }),
                    }
                    if let Some(error) = &view.name_error {
                        span { class: "caption error", "{error}" }
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "Description" }
                    textarea {
                        class: "field area",
                        rows: "3",
                        initial_value: "{view.description}",
                        oninput: move |e| send(Intent::SetProjectDescription { description: e.value() }),
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "Abbreviation" }
                    input {
                        class: "field abbreviation",
                        placeholder: "{view.abbreviation_placeholder}",
                        initial_value: "{view.abbreviation}",
                        autocapitalize: "characters",
                        oninput: move |e| send(Intent::SetProjectAbbreviation { abbreviation: e.value() }),
                    }
                    if let Some(error) = &view.abbreviation_error {
                        span { class: "caption error", "{error}" }
                    } else {
                        span { class: "caption", "Leave empty to use the first letters of the name." }
                    }
                }
                div { class: "form-field",
                    span { class: "field-label", "Colour" }
                    div { class: "swatches", role: "radiogroup", aria_label: "Colour",
                        for swatch in view.swatches.iter() {
                            {
                                let hex = swatch.color_hex.clone();
                                let style = format!("background: {}; color: {};", swatch.color_hex, swatch.text_color_hex);
                                let class = if swatch.selected { "swatch selected" } else { "swatch" };
                                rsx! {
                                    button {
                                        key: "{swatch.color_hex}",
                                        class: "{class}",
                                        style: "{style}",
                                        role: "radio",
                                        aria_checked: "{swatch.selected}",
                                        aria_label: "{swatch.color_hex}",
                                        title: "{swatch.color_hex}",
                                        onclick: move |_| {
                                            colour_epoch += 1;
                                            send(Intent::SetProjectColor { hex: hex.clone() });
                                        },
                                        if swatch.selected {
                                            "✓"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "colour-row",
                        input {
                            key: "{colour_epoch}",
                            class: "field hex",
                            aria_label: "Colour as a hex code",
                            placeholder: "#RRGGBB",
                            initial_value: "{view.color_hex}",
                            oninput: move |e| send(Intent::SetProjectColor { hex: e.value() }),
                        }
                        button {
                            class: "btn",
                            onclick: move |_| {
                                colour_epoch += 1;
                                send(Intent::ShuffleProjectColor { seed: seed() });
                            },
                            "Shuffle"
                        }
                    }
                    if let Some(error) = &view.color_error {
                        span { class: "caption error", "{error}" }
                    } else if view.custom_color {
                        span { class: "caption", "A custom colour." }
                    }
                }
                div { class: "form-field",
                    span { class: "field-label", "Picture" }
                    div { class: "colour-row",
                        label { class: if view.can_set_avatar { "btn file" } else { "btn file disabled" },
                            "Choose image…"
                            input {
                                r#type: "file",
                                accept: "image/png,image/jpeg,image/webp",
                                disabled: !view.can_set_avatar,
                                onchange: move |e| {
                                    let Some(file) = e.files().into_iter().next() else {
                                        return;
                                    };
                                    spawn(async move {
                                        match pick(file).await {
                                            Ok((mime, bytes)) => {
                                                use base64::Engine as _;
                                                let url = format!(
                                                    "data:{mime};base64,{}",
                                                    base64::engine::general_purpose::STANDARD.encode(&bytes)
                                                );
                                                preview.set(Some(url));
                                                note.set(None);
                                                send(Intent::SetProjectAvatar { mime: mime.to_owned(), bytes });
                                            }
                                            Err(message) => note.set(Some(message)),
                                        }
                                    });
                                },
                            }
                        }
                        button {
                            class: "btn",
                            disabled: !view.can_remove_avatar,
                            onclick: move |_| {
                                preview.set(None);
                                note.set(None);
                                send(Intent::RemoveProjectAvatar);
                            },
                            "Remove picture"
                        }
                    }
                    match view.avatar {
                        AvatarState::Pending => rsx! { span { class: "caption", "A new picture, saved with the project." } },
                        AvatarState::Removed => rsx! { span { class: "caption", "The picture is removed when you save." } },
                        _ => rsx! { span { class: "caption", "Scaled to at most {avatar::MAX_SIDE} px." } },
                    }
                    if let Some(error) = avatar_error {
                        span { class: "caption error", "{error}" }
                    }
                }
                div { class: "actions",
                    ActionButton {
                        label: if view.saving { "Saving…" } else { "Save" },
                        primary: true,
                        enabled: view.can_save,
                        reason: view.save_disabled_reason.clone(),
                        onclick: move |()| send(Intent::SaveProject),
                    }
                    button { class: "btn", disabled: view.saving, onclick: move |_| send(Intent::Back), "Cancel" }
                }
            }
        }
    }
}

/// Reads the picked file and scales it, off the UI thread.
async fn pick(file: dioxus::html::FileData) -> Result<(&'static str, Vec<u8>), String> {
    if file.size() > avatar::MAX_INPUT_BYTES as u64 {
        return Err("That file is too large to read. Pick a smaller image.".to_owned());
    }
    let bytes = file
        .read_bytes()
        .await
        .map_err(|_| "That file could not be read.".to_owned())?;
    let prepared = crate::runtime()
        .spawn_blocking(move || avatar::prepare(&bytes))
        .await
        .map_err(|_| "That image could not be prepared.".to_owned())??;
    Ok((prepared.mime, prepared.bytes))
}

#[component]
pub fn RepositoriesScreen(view: RepositoriesView) -> Element {
    let show = view.show_archived;
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "toolbar",
                AddMenu { actions: view.add_actions.clone() }
            }
            if let Some(add) = &view.add {
                AddSheet { view: add.clone() }
            }
            if view.archived_count > 0 || view.show_archived {
                div { class: "chips",
                    button {
                        class: if show { "chip selected" } else { "chip" },
                        aria_pressed: "{show}",
                        onclick: move |_| send(Intent::SetShowArchivedRepositories { show: !show }),
                        "Show archived"
                        span { class: "chip-count", "{view.archived_count}" }
                    }
                }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
                if !view.empty_actions.is_empty() {
                    EmptyActions { actions: view.empty_actions.clone() }
                }
            } else {
                ul { class: "card list",
                    for row in view.rows.iter() {
                        {
                            let id = row.id.clone();
                            let names = row.project_names.join("\n");
                            rsx! {
                                li { key: "{row.id}",
                                    button { class: "row", onclick: move |_| send(Intent::OpenRepository { repository_id: id.clone() }),
                                        span { class: "row-lead", Icon { d: ICON_REPOSITORY } }
                                        div { class: "row-main",
                                            div { class: "row-title",
                                                "{row.name}"
                                                if row.archived {
                                                    span { class: "tag", "Archived" }
                                                }
                                            }
                                            div { class: "row-sub", "{row.meta}" }
                                        }
                                        if !row.visible_projects.is_empty() {
                                            div { class: "badge-stack", title: "{names}",
                                                for (n, badge) in row.visible_projects.iter().enumerate() {
                                                    span { key: "{n}", class: "badge-ring",
                                                        Badge { badge: badge.clone(), size: BadgeSize::Small }
                                                    }
                                                }
                                                if row.more_projects > 0 {
                                                    span { class: "badge-ring",
                                                        span { class: "badge-more", "+{row.more_projects}" }
                                                    }
                                                }
                                            }
                                        }
                                        div { class: "row-trailing", "›" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn RepositoryDetailScreen(view: RepositoryDetailView) -> Element {
    let mut draft = use_signal(|| view.name.clone());
    let new_name = draft().trim().to_owned();
    let unchanged = new_name == view.name || new_name.is_empty();
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            section { class: "card pad",
                div { class: "title-row",
                    h2 { class: "h2", "{view.name}" }
                    if view.archived {
                        Pill { label: "Archived", tone: ot_app_core::Tone::Neutral }
                    }
                    if view.working || view.loading {
                        span { class: "spinner", "Working…" }
                    }
                }
                if let Some(label) = &view.busy_label {
                    div { class: "subtitle", "{label}" }
                }
                div { class: "fields",
                    if let Some(url) = &view.remote_url {
                        crate::common::Field { label: "Remote", value: url.clone() }
                    }
                    if let Some(branch) = &view.default_branch {
                        crate::common::Field { label: "Default branch", value: branch.clone() }
                    }
                }
                div { class: "rename",
                    input {
                        key: "{view.repository_id}",
                        class: "field",
                        aria_label: "Repository name",
                        initial_value: "{view.name}",
                        disabled: !view.can_rename,
                        title: view.rename_disabled_reason.clone().unwrap_or_default(),
                        oninput: move |e| draft.set(e.value()),
                    }
                    button {
                        class: "btn",
                        disabled: !view.can_rename || unchanged,
                        title: view.rename_disabled_reason.clone().unwrap_or_default(),
                        onclick: move |_| send(Intent::RenameRepository { name: new_name.clone() }),
                        "Rename"
                    }
                }
                if !view.can_rename && let Some(reason) = &view.rename_disabled_reason {
                    div { class: "caption", "{reason}" }
                }
                div { class: "actions",
                    {
                        let repository_id = view.repository_id.clone();
                        rsx! {
                            button {
                                class: "btn",
                                onclick: move |_| {
                                    send(Intent::OpenIssues { repository_id: Some(repository_id.clone()) });
                                },
                                "Issues"
                            }
                        }
                    }
                    if let Some(publish) = &view.publish {
                        PublishButton { view: publish.clone() }
                    }
                    if view.archived {
                        ActionButton {
                            label: "Unarchive",
                            enabled: view.can_unarchive,
                            reason: view.unarchive_disabled_reason.clone(),
                            onclick: move |()| send(Intent::UnarchiveRepository),
                        }
                    } else {
                        ActionButton {
                            label: "Archive",
                            enabled: view.can_archive,
                            reason: view.archive_disabled_reason.clone(),
                            onclick: move |()| send(Intent::ArchiveRepository),
                        }
                    }
                    ConfirmButton {
                        label: "Delete repository",
                        prompt: "Delete this repository? This cannot be undone.",
                        confirm_label: "Delete",
                        enabled: view.can_delete,
                        reason: view.delete_disabled_reason.clone(),
                        onconfirm: move |()| send(Intent::DeleteRepository),
                    }
                }
            }
            crate::mcp::McpRepositoryBlock { view: view.mcp.clone() }
            crate::actions_editor::ActionsBlock { view: view.actions.clone() }
            h3 { class: "section", "Projects" }
            if view.projects.is_empty() {
                Empty { text: "This repository is not in a project" }
            } else {
                ul { class: "card list",
                    for project in view.projects.iter() {
                        {
                            let id = project.id.clone();
                            rsx! {
                                li { key: "{project.id}",
                                    button { class: "row", onclick: move |_| send(Intent::OpenProject { project_id: id.clone() }),
                                        Badge { badge: project.badge.clone(), size: BadgeSize::Medium }
                                        div { class: "row-main", div { class: "row-title", "{project.name}" } }
                                        div { class: "row-trailing", "›" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            h3 { class: "section", "Checkouts" }
            if view.checkouts.is_empty() {
                Empty { text: "No checkouts" }
            } else {
                ul { class: "card list",
                    for checkout in view.checkouts.iter() {
                        li { key: "{checkout.id}", class: "row static",
                            div { class: "row-main",
                                div { class: "row-title",
                                    "{checkout.name}"
                                    span { class: "tag", "{checkout.kind_label}" }
                                    if checkout.busy {
                                        span { class: "tag", "In use" }
                                    }
                                }
                                div { class: "row-sub pre", "{checkout.path}" }
                                if let Some(branch) = &checkout.branch {
                                    div { class: "row-sub", "{branch}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
