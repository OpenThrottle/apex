// Repositories: the list (with a show-archived switch) and one repository's detail.

import SwiftUI

struct RepositoriesScreen: View {
    let view: RepositoriesView
    let send: (Intent) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Tokens.Space.md) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                if view.archivedCount > 0 || view.showArchived {
                    Toggle(isOn: Binding(
                        get: { view.showArchived },
                        set: { send(.setShowArchivedRepositories(show: $0)) }
                    )) {
                        Text("Show archived (\(view.archivedCount))").otFont(.body)
                    }
                }
                if let message = view.emptyMessage {
                    EmptyState(icon: "externaldrive", text: message)
                } else {
                    Card {
                        VStack(spacing: 0) {
                            ForEach(Array(view.rows.enumerated()), id: \.element.id) { index, row in
                                if index > 0 { Divider().overlay(Tokens.Colors.border) }
                                Button { send(.openRepository(repositoryId: row.id)) } label: {
                                    NavRow(
                                        title: row.name,
                                        subtitles: [row.remoteUrl, row.projectsLabel].compactMap { $0 },
                                        tag: row.archived ? "Archived" : nil
                                    ) {
                                        HStack(spacing: -Tokens.Space.xs) {
                                            ForEach(Array(row.projects.enumerated()), id: \.offset) { _, badge in
                                                ProjectBadgeView(badge: badge, size: .small)
                                            }
                                        }
                                    }
                                }
                                .buttonStyle(.plain)
                            }
                        }
                    }
                }
            }
            .padding(Tokens.Space.lg)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }
}

struct RepositoryDetailScreen: View {
    let view: RepositoryDetailView
    let send: (Intent) -> Void
    @State private var draft: String

    init(view: RepositoryDetailView, send: @escaping (Intent) -> Void) {
        self.view = view
        self.send = send
        _draft = State(initialValue: view.name)
    }

    private var newName: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Tokens.Space.lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                header
                projects
                checkouts
            }
            .padding(Tokens.Space.lg)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .id(view.repositoryId)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.md) {
            HStack(spacing: Tokens.Space.sm) {
                Text(view.name).otFont(.title).foregroundStyle(Tokens.Colors.text)
                if view.archived { Pill(text: "Archived", tone: .neutral) }
                if view.working || view.loading { ProgressView().controlSize(.small) }
            }
            if let label = view.busyLabel {
                Text(label).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            if view.remoteUrl != nil || view.defaultBranch != nil {
                Card {
                    VStack(spacing: 0) {
                        if let url = view.remoteUrl {
                            FieldRow(label: "Remote", value: url, last: view.defaultBranch == nil)
                        }
                        if let branch = view.defaultBranch {
                            FieldRow(label: "Default branch", value: branch, last: true)
                        }
                    }
                }
            }
            VStack(alignment: .leading, spacing: Tokens.Space.xs) {
                HStack(spacing: Tokens.Space.md) {
                    TextField("Repository name", text: $draft)
                        .textFieldStyle(.roundedBorder)
                        .disabled(!view.canRename)
                    Button("Rename") { send(.renameRepository(name: newName)) }
                        .buttonStyle(.bordered)
                        .disabled(!view.canRename || newName.isEmpty || newName == view.name)
                }
                if !view.canRename { Reason(text: view.renameDisabledReason) }
            }
            HStack(alignment: .top, spacing: Tokens.Space.lg) {
                if view.archived {
                    ReasonButton(
                        title: "Unarchive", enabled: view.canUnarchive, reason: view.unarchiveDisabledReason
                    ) { send(.unarchiveRepository) }
                } else {
                    ReasonButton(
                        title: "Archive", enabled: view.canArchive, reason: view.archiveDisabledReason
                    ) { send(.archiveRepository) }
                }
                ConfirmButton(
                    title: "Delete repository", prompt: "Delete this repository? This cannot be undone.",
                    confirmLabel: "Delete", enabled: view.canDelete, reason: view.deleteDisabledReason
                ) { send(.deleteRepository) }
                Spacer(minLength: 0)
            }
        }
    }

    private var projects: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            SectionHeader(text: "Projects", count: view.projects.count)
            if view.projects.isEmpty {
                Text("This repository is not in a project.").otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.projects.enumerated()), id: \.element.id) { index, project in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            Button { send(.openProject(projectId: project.id)) } label: {
                                NavRow(title: project.name) {
                                    ProjectBadgeView(badge: project.badge, size: .medium)
                                }
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
    }

    private var checkouts: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            SectionHeader(text: "Checkouts", count: view.checkouts.count)
            if view.checkouts.isEmpty {
                Text("No checkouts.").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.checkouts.enumerated()), id: \.element.id) { index, checkout in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: Tokens.Space.sm) {
                                    Text(checkout.name).otFont(.body, weight: .semibold)
                                        .foregroundStyle(Tokens.Colors.text)
                                    SoftPill(text: checkout.kindLabel, tone: .neutral)
                                    if checkout.busy { SoftPill(text: "In use", tone: .warning) }
                                }
                                Text(checkout.path).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                                    .textSelection(.enabled)
                                if let branch = checkout.branch {
                                    Text(branch).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                                }
                            }
                            .padding(.vertical, Tokens.Space.sm)
                            .padding(.horizontal, Tokens.Space.md)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            }
        }
    }
}
