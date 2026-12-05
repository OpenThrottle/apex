// Repositories: the list (with a show-archived switch) and one repository's detail.

import SwiftUI

struct RepositoriesScreen: View {
    let view: RepositoriesView
    let send: (Intent) -> Void
    /// Not private: a private stored property would make the memberwise init private.
    let scale = OTScale()

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .md) {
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
                    OTHStack(alignment: .top, spacing: .md) {
                        ForEach(Array(view.emptyActions.enumerated()), id: \.offset) { _, item in
                            ReasonButton(
                                title: item.label, enabled: item.enabled, reason: item.disabledReason,
                                prominent: item.action == .addFolder
                            ) { send(.addRepository(input: .open(action: item.action))) }
                        }
                    }
                    .frame(maxWidth: .infinity)
                } else {
                    Card {
                        VStack(spacing: 0) {
                            ForEach(Array(view.rows.enumerated()), id: \.element.id) { index, row in
                                if index > 0 { Divider().overlay(Tokens.Colors.border) }
                                Button { send(.openRepository(repositoryId: row.id)) } label: {
                                    RepositoryRow(row: row)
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
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu("Add") {
                    ForEach(Array(view.addActions.enumerated()), id: \.offset) { _, item in
                        Button(item.label) { send(.addRepository(input: .open(action: item.action))) }
                            .disabled(!item.enabled)
                            .help(item.disabledReason ?? "")
                    }
                }
                .disabled(view.addActions.isEmpty)
            }
        }
        .sheet(isPresented: Binding(
            get: { view.add != nil },
            set: { if !$0 && view.add != nil { send(.addRepository(input: .close)) } }
        )) {
            if let add = view.add { AddRepositorySheet(view: add, send: send) }
        }
    }
}

/// One repository in the list: a fixed-width glyph (so every title lines up), the name over one
/// muted meta line, then the capped stack of its projects' badges before the chevron.
private struct RepositoryRow: View {
    let row: RepositoryRowView
    @Environment(\.otTextScale) private var textScale
    @ScaledMetric(relativeTo: .body) private var glyphSlot: CGFloat = 20
    private let scale = OTScale()

    var body: some View {
        OTHStack(spacing: .md) {
            Image(systemName: "folder")
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
                .frame(width: (glyphSlot * textScale).rounded())
            OTVStack(alignment: .leading, spacing: .xxs) {
                OTHStack(spacing: .sm) {
                    Text(row.name).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1)
                    if row.archived { SoftPill(text: "Archived", tone: .neutral) }
                }
                Text(row.meta).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
            }
            OTSpacer(minLength: .sm)
            if !row.visibleProjects.isEmpty {
                HStack(spacing: -scale(.xxs)) {
                    ForEach(Array(row.visibleProjects.enumerated()), id: \.offset) { _, badge in
                        ProjectBadgeView(badge: badge, size: .small).ringed()
                    }
                    if row.moreProjects > 0 {
                        Text("+\(row.moreProjects)")
                            .otFont(.caption, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
                            .otPadding(.horizontal, .xs)
                            .frame(minHeight: (20 * textScale).rounded())
                            .background(Tokens.Colors.border, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
                            .ringed()
                    }
                }
                .fixedSize()
                .help(row.projectNames.joined(separator: "\n"))
            }
            Image(systemName: "chevron.right")
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

private extension View {
    /// A ring in the card's surface colour, so overlapping badges stay apart.
    func ringed() -> some View {
        otPadding(.xxs)
            .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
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
            OTVStack(alignment: .leading, spacing: .lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                header
                if let publish = view.publish { PublishButton(view: publish, send: send) }
                Button { send(.openIssues(repositoryId: view.repositoryId)) } label: {
                    Label("Issues", systemImage: "exclamationmark.circle")
                }
                .buttonStyle(.bordered)
                McpRepositoryBlock(view: view.mcp, send: send)
                SkillsRepositoryBlock(view: view.mcp.skills, repositoryId: view.repositoryId, send: send)
                #if os(macOS)
                ActionsBlock(view: view.actions, send: send)
                #endif
                projects
                checkouts
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .id(view.repositoryId)
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .sm) {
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
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .md) {
                    TextField("Repository name", text: $draft)
                        .otField()
                        .disabled(!view.canRename)
                    Button("Rename") { send(.renameRepository(name: newName)) }
                        .buttonStyle(.bordered)
                        .disabled(!view.canRename || newName.isEmpty || newName == view.name)
                }
                if !view.canRename { Reason(text: view.renameDisabledReason) }
            }
            OTHStack(alignment: .top, spacing: .lg) {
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
        OTVStack(alignment: .leading, spacing: .sm) {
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
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Checkouts", count: view.checkouts.count)
            if view.checkouts.isEmpty {
                Text("No checkouts.").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.checkouts.enumerated()), id: \.element.id) { index, checkout in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            OTVStack(alignment: .leading, spacing: .xxs) {
                                OTHStack(spacing: .sm) {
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
                            .otPadding(.vertical, .sm)
                            .otPadding(.horizontal, .md)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            }
        }
    }
}
