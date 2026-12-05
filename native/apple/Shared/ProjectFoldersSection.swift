// A project's folders on its detail screen (OT plan a2a61f62): the root and external folders it looks
// for repositories in, Add folder, Import workspace, Rescan, the remove confirmation and the result
// of the last add or import. It decides nothing: `ProjectFoldersView` carries every label and what
// is allowed. The Mac opens a system panel whenever a request counter changes and answers the model
// with the path or a cancel; where there is no panel (a phone, a remote Mac) the path is typed.

import SwiftUI
#if os(macOS)
import UniformTypeIdentifiers
#endif

struct ProjectFoldersSection: View {
    let view: ProjectFoldersView
    let send: (Intent) -> Void
    @State private var typed = ""
    #if os(macOS)
    /// The newest request already answered: a request is one panel, however often the view is drawn.
    @State private var addAnswered: UInt64 = 0
    @State private var importAnswered: UInt64 = 0
    #endif

    private func folders(_ input: FolderInput) { send(.projectFolders(input: input)) }

    /// Whether a system panel picks the path: only the Mac, and only on the daemon's own machine.
    private var usesPanel: Bool {
        #if os(macOS)
        view.usesPanel
        #else
        false
        #endif
    }

    private var path: String { typed.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Folders")
            list
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let result = view.result {
                FolderResultCard(result: result) { folders(.dismissResult) }
            }
            if !usesPanel {
                // Not on the daemon's machine: no native panel, so the path is typed.
                TextField("/path/to/folder or workspace.code-workspace", text: $typed)
                    .otField()
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                    .accessibilityLabel("Folder or workspace path")
            }
            actions
            if !view.canAdd, let reason = view.addDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            TouchReasons(reasons: [view.canRescan ? nil : view.rescanDisabledReason])
        }
        .alert(
            "Remove folder",
            isPresented: Binding(get: { view.removeConfirm != nil }, set: { _ in }),
            presenting: view.removeConfirm
        ) { confirm in
            Button(confirm.confirmLabel, role: .destructive) { folders(.confirmRemoveFolder) }
            Button("Cancel", role: .cancel) { folders(.cancelRemoveFolder) }
        } message: { confirm in
            Text("\(confirm.path)\n\(confirm.message)")
        }
        #if os(macOS)
        .task(id: view.addPanelRequest) { await runAddPanel() }
        .task(id: view.importPanelRequest) { await runImportPanel() }
        #endif
    }

    @ViewBuilder private var list: some View {
        if view.loading {
            Text("Loading folders…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        } else if view.folders.isEmpty {
            Text(view.emptyMessage ?? "No folders yet").otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
        } else {
            Card {
                VStack(spacing: 0) {
                    ForEach(Array(view.folders.enumerated()), id: \.element.id) { index, row in
                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                        FolderRow(row: row) { folders(.removeFolder(folderId: row.id)) }
                    }
                }
            }
            Text(view.foldersLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
    }

    private var actions: some View {
        OTHStack(spacing: .md) {
            Button("Add folder") {
                folders(usesPanel ? .addFolder : .folderChosen(path: path))
            }
            .buttonStyle(.bordered)
            .disabled(!view.canAdd || (!usesPanel && path.isEmpty))
            .otDisabledHelp(enabled: view.canAdd, reason: view.addDisabledReason)
            Button("Import workspace") {
                folders(usesPanel ? .importWorkspace : .workspaceChosen(path: path))
            }
            .buttonStyle(.bordered)
            .disabled(!view.canImport || (!usesPanel && path.isEmpty))
            .otDisabledHelp(enabled: view.canImport, reason: view.addDisabledReason)
            Button("Rescan") { folders(.rescan) }
                .buttonStyle(.bordered)
                .disabled(!view.canRescan)
                .otDisabledHelp(enabled: view.canRescan, reason: view.rescanDisabledReason)
            if let working = view.working {
                ProgressView().controlSize(.small)
                Text(working).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Spacer(minLength: 0)
        }
    }

    #if os(macOS)
    @MainActor private func runAddPanel() async {
        guard view.usesPanel, view.addPanelRequest != 0, view.addPanelRequest != addAnswered else { return }
        addAnswered = view.addPanelRequest
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        let response = await withCheckedContinuation { continuation in
            panel.begin { continuation.resume(returning: $0) }
        }
        if response == .OK, let url = panel.url {
            folders(.folderChosen(path: url.path))
        } else {
            folders(.panelCancelled)
        }
    }

    @MainActor private func runImportPanel() async {
        guard view.usesPanel, view.importPanelRequest != 0, view.importPanelRequest != importAnswered else {
            return
        }
        importAnswered = view.importPanelRequest
        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        panel.allowsMultipleSelection = false
        if let type = UTType(filenameExtension: "code-workspace") {
            panel.allowedContentTypes = [type]
        }
        let response = await withCheckedContinuation { continuation in
            panel.begin { continuation.resume(returning: $0) }
        }
        if response == .OK, let url = panel.url {
            folders(.workspaceChosen(path: url.path))
        } else {
            folders(.panelCancelled)
        }
    }
    #endif
}

private struct FolderRow: View {
    let row: FolderRowView
    let remove: () -> Void

    var body: some View {
        OTHStack(alignment: .top, spacing: .md) {
            OTVStack(alignment: .leading, spacing: .xxs) {
                OTHStack(spacing: .sm) {
                    Text(row.path)
                        .otFont(.mono)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1)
                        .truncationMode(.head)
                        .help(row.path)
                    SoftPill(text: row.kindLabel, tone: .neutral)
                }
                if let label = row.repositoriesLabel {
                    Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                if !row.canRemove { TouchReasons(reasons: [row.removeDisabledReason]) }
            }
            OTSpacer(minLength: .sm)
            Button("Remove", role: .destructive, action: remove)
                .buttonStyle(.bordered)
                .disabled(!row.canRemove)
                .otDisabledHelp(enabled: row.canRemove, reason: row.removeDisabledReason)
                .accessibilityLabel("Remove folder \(row.path)")
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// What the last add or import did: its summary, the entries it refused and its warnings.
private struct FolderResultCard: View {
    let result: FolderResultView
    let dismiss: () -> Void

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(result.title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                Text(result.summary).otFont(.body).foregroundStyle(Tokens.Colors.text)
                ForEach(Array(result.refused.enumerated()), id: \.offset) { _, refusal in
                    OTVStack(alignment: .leading, spacing: .xxs) {
                        Text(refusal.path).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                        Text(refusal.reason).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                    }
                }
                ForEach(Array(result.warnings.enumerated()), id: \.offset) { _, warning in
                    Text(warning).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                }
                Button("Dismiss", action: dismiss).buttonStyle(.bordered)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .otPadding(.md)
        }
        .accessibilityElement(children: .contain)
    }
}
