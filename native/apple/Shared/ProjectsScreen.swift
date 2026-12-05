// Projects: the list, and one project's detail (its repositories, link picker and plans).

import SwiftUI

struct ProjectsScreen: View {
    let view: ProjectsView
    let send: (Intent) -> Void

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .md) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                ReasonButton(
                    title: "New project", enabled: view.canCreate, reason: view.createDisabledReason,
                    prominent: true
                ) { send(.openProjectEditor(projectId: nil, seed: newSeed())) }
                if let message = view.emptyMessage {
                    EmptyState(icon: "folder", text: message)
                } else {
                    Card {
                        VStack(spacing: 0) {
                            ForEach(Array(view.rows.enumerated()), id: \.element.id) { index, row in
                                if index > 0 { Divider().overlay(Tokens.Colors.border) }
                                Button { send(.openProject(projectId: row.id)) } label: {
                                    NavRow(
                                        title: row.name,
                                        subtitles: [row.description, "\(row.repositoriesLabel) · \(row.plansLabel)"]
                                            .compactMap { $0 }
                                    ) { ProjectBadgeView(badge: row.badge, size: .medium) }
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                }
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }
}

struct ProjectDetailScreen: View {
    let view: ProjectDetailView
    let send: (Intent) -> Void
    /// The repository picked to link; the first choice stands until another is picked.
    @State private var linkChoice: String?

    private var chosen: String? {
        let ids = view.linkableRepositories.map(\.id)
        if let linkChoice, ids.contains(linkChoice) { return linkChoice }
        return ids.first
    }

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                header
                ProjectFoldersSection(view: view.folders, send: send)
                repositories
                plans
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .md) {
                ProjectBadgeView(badge: view.badge, size: .large)
                Text(view.name).otFont(.title).foregroundStyle(Tokens.Colors.text)
                if view.working || view.loading { ProgressView().controlSize(.small) }
            }
            if let description = view.description {
                Text(description).otFont(.body).foregroundStyle(Tokens.Colors.text)
            }
            OTHStack(alignment: .top, spacing: .lg) {
                ReasonButton(title: "Edit", enabled: view.canEdit, reason: view.editDisabledReason) {
                    send(.openProjectEditor(projectId: view.projectId, seed: newSeed()))
                }
                ConfirmButton(
                    title: "Delete project",
                    prompt: "Delete this project? Its plans stay, without a project.",
                    confirmLabel: "Delete", enabled: view.canDelete, reason: view.deleteDisabledReason
                ) { send(.deleteProject) }
                Spacer(minLength: 0)
            }
        }
    }

    private var repositories: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Repositories", count: view.repositories.count)
            if view.repositories.isEmpty {
                Text("No repositories are linked yet.").otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.repositories.enumerated()), id: \.element.id) { index, repo in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            HStack(alignment: .top) {
                                Button { send(.openRepository(repositoryId: repo.id)) } label: {
                                    NavRow(
                                        title: repo.name,
                                        subtitles: [repo.remoteUrl].compactMap { $0 },
                                        tag: repo.archived ? "Archived" : nil,
                                        warning: repo.missingLabel
                                    ) { EmptyView() }
                                }
                                .buttonStyle(.plain)
                                ConfirmButton(
                                    title: "Unlink", prompt: "Unlink this repository from the project?",
                                    confirmLabel: "Unlink", enabled: repo.canUnlink,
                                    reason: repo.unlinkDisabledReason
                                ) { send(.unlinkRepository(repositoryId: repo.id)) }
                                .otPadding(.trailing, .md)
                                .otPadding(.top, .sm)
                            }
                        }
                    }
                }
            }
            linkRow
        }
    }

    @ViewBuilder private var linkRow: some View {
        if view.linkableRepositories.isEmpty {
            if !view.canLink { Reason(text: view.linkDisabledReason) }
        } else {
            OTHStack(alignment: .top, spacing: .md) {
                Picker("Repository to link", selection: Binding(
                    get: { chosen ?? "" }, set: { linkChoice = $0 }
                )) {
                    ForEach(view.linkableRepositories, id: \.id) { repo in
                        Text(repo.name).tag(repo.id)
                    }
                }
                .disabled(!view.canLink)
                ReasonButton(
                    title: "Link repository", enabled: view.canLink && chosen != nil,
                    reason: view.linkDisabledReason
                ) { if let chosen { send(.linkRepository(repositoryId: chosen)) } }
            }
        }
    }

    private var plans: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text(view.plansLabel).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            if view.plans.isEmpty {
                Text("No plans in this project yet.").otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
            } else {
                OTVStack(spacing: .sm) {
                    ForEach(view.plans, id: \.id) { row in
                        Button { send(.openPlan(planId: row.id)) } label: { PlanRow(row: row) }
                            .buttonStyle(.plain)
                    }
                }
            }
        }
    }
}
