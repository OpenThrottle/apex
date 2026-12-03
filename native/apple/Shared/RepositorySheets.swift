// The Repositories screen's Add menu sheets (Add folder, Clone, New project) and the repository
// detail's Publish sheet (OT plan 9be2c046). They decide nothing: every label, enabled state and
// disabled reason comes from app-core's `AddRepositoryView` and `PublishView`, and each control sends
// an `AddRepositoryInput` or a `PublishInput`. Only structural labels (Cancel, Search, URL) live here.

import SwiftUI
#if os(macOS)
import AppKit
#endif

/// A sheet's frame: the title, the scrolling form, and a footer with the model's reason beside the
/// buttons.
struct RepoSheet<Content: View, Footer: View>: View {
    let title: String
    @ViewBuilder var content: Content
    @ViewBuilder var footer: Footer
    private let scale = OTScale()

    var body: some View {
        VStack(spacing: 0) {
            Text(title).otFont(.headline).foregroundStyle(Tokens.Colors.text)
                .frame(maxWidth: .infinity, alignment: .leading)
                .otPadding(.lg)
            Divider().overlay(Tokens.Colors.border)
            ScrollView {
                OTVStack(alignment: .leading, spacing: .md) { content }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.lg)
            }
            Divider().overlay(Tokens.Colors.border)
            OTHStack(spacing: .md) { footer }
                .otPadding(.md)
        }
        .background(Tokens.Colors.surface)
        #if os(macOS)
        .frame(width: scale(520), height: scale(560))
        #endif
    }
}

private func muted(_ text: String) -> some View {
    Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        .fixedSize(horizontal: false, vertical: true)
}

private func field(_ label: String, @ViewBuilder _ content: () -> some View) -> some View {
    OTVStack(alignment: .leading, spacing: .xs) {
        Text(label).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
        content()
    }
}

/// A text field that edits locally and reports every change. The model's value flows back in
/// whenever the field is not being typed in (picking a repository fills the URL).
private struct SyncedField: View {
    let value: String
    var placeholder = ""
    var label: String = ""
    var mono = false
    var disabled = false
    let onChange: (String) -> Void
    @State private var draft: String
    @FocusState private var focused: Bool

    init(
        value: String, placeholder: String = "", label: String = "", mono: Bool = false,
        disabled: Bool = false, onChange: @escaping (String) -> Void
    ) {
        self.value = value
        self.placeholder = placeholder
        self.label = label
        self.mono = mono
        self.disabled = disabled
        self.onChange = onChange
        _draft = State(initialValue: value)
    }

    var body: some View {
        TextField(placeholder.isEmpty ? label : placeholder, text: $draft)
            .textFieldStyle(.roundedBorder)
            .otFont(mono ? .mono : .body)
            .focused($focused)
            .disabled(disabled)
            .autocorrectionDisabled()
            #if os(iOS)
            .textInputAutocapitalization(.never)
            #endif
            .onChange(of: draft) { _, new in if new != value { onChange(new) } }
            .onChange(of: value) { _, new in if !focused && new != draft { draft = new } }
    }
}

private struct Working: View {
    var body: some View {
        OTHStack(spacing: .sm) {
            ProgressView().controlSize(.small)
            Text("Working…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
    }
}

/// The forge choice: an optional "No remote" first, then each forge, a disabled one carrying its
/// reason underneath.
private struct ForgeChoices: View {
    let forges: [ForgeTabView]
    let loading: Bool
    var noRemote: (label: String, selected: Bool)?
    let pick: (String?) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            ScrollView(.horizontal, showsIndicators: false) {
                OTHStack(spacing: .xs) {
                    if let noRemote {
                        chip(noRemote.label, selected: noRemote.selected, enabled: true, reason: nil) { pick(nil) }
                    }
                    ForEach(forges, id: \.id) { forge in
                        chip(forge.name, selected: forge.selected, enabled: forge.enabled, reason: forge.reason) {
                            pick(forge.id)
                        }
                    }
                }
            }
            ForEach(forges.filter { !$0.enabled }, id: \.id) { forge in
                if let reason = forge.reason { muted("\(forge.name): \(reason)") }
            }
            if loading { Working() }
        }
    }

    private func chip(
        _ title: String, selected: Bool, enabled: Bool, reason: String?, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(title).otFont(.body, weight: selected ? .semibold : .regular)
                .foregroundStyle(selected ? Color.white : Tokens.Colors.text)
                .otPadding(.vertical, .xs)
                .otPadding(.horizontal, .md)
                .background(
                    selected ? Tokens.Colors.toneActive : Tokens.Colors.surfaceRaised, in: Capsule()
                )
                .overlay(Capsule().stroke(Tokens.Colors.border))
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.5)
        .help(reason ?? "")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

private struct OwnerPicker: View {
    let owners: [OwnerChoiceView]
    let selected: String?
    let loading: Bool
    var all: String?
    let pick: (String?) -> Void

    var body: some View {
        if !owners.isEmpty || loading {
            OTHStack(spacing: .sm) {
                Picker("Owner", selection: Binding(get: { selected }, set: pick)) {
                    if let all { Text(all).tag(String?.none) }
                    ForEach(owners, id: \.id) { owner in Text(owner.label).tag(String?.some(owner.id)) }
                }
                .pickerStyle(.menu)
                .labelsHidden()
                if loading { Working() }
                Spacer(minLength: 0)
            }
        }
    }
}

/// The steps already done and the actions left after a publish stopped partway.
private struct IncompleteBlock: View {
    let view: PublishIncompleteView
    var canOpen: Bool
    let retry: () -> Void
    let open: () -> Void
    @Environment(\.openURL) private var openURL

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Banner(text: view.message, tone: .warning)
            if !view.finished.isEmpty {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    ForEach(view.finished, id: \.self) { step in
                        Label(step, systemImage: "checkmark").otFont(.body)
                            .foregroundStyle(Tokens.Colors.toneSuccess)
                    }
                }
            }
            OTHStack(spacing: .md) {
                Button(view.retrying ? "Working…" : view.retryLabel, action: retry)
                    .buttonStyle(.borderedProminent).tint(Tokens.Colors.toneActive)
                    .disabled(!view.canRetry)
                if canOpen { Button(view.openLabel, action: open).buttonStyle(.bordered) }
                if let url = view.webUrl.flatMap(URL.init(string:)) {
                    Button("Open on the web") { openURL(url) }.buttonStyle(.bordered)
                }
            }
        }
    }
}

// MARK: Add

struct AddRepositorySheet: View {
    let view: AddRepositoryView
    let send: (Intent) -> Void

    var body: some View {
        switch view {
        case let .addFolder(view): AddFolderSheet(view: view, send: send)
        case let .clone(view): CloneSheet(view: view, send: send)
        case let .newProject(view): NewProjectSheet(view: view, send: send)
        }
    }
}

private func add(_ send: (Intent) -> Void, _ input: AddRepositoryInput) {
    send(.addRepository(input: input))
}

private struct CancelButton: View {
    let send: (Intent) -> Void
    var disabled = false
    var body: some View {
        Button("Cancel") { add(send, .close) }.buttonStyle(.bordered).disabled(disabled)
            .keyboardShortcut(.cancelAction)
    }
}

private struct FooterReason: View {
    let text: String?
    var body: some View {
        if let text { muted(text) }
        Spacer(minLength: 0)
    }
}

private struct AddFolderSheet: View {
    let view: AddFolderView
    let send: (Intent) -> Void
    #if os(macOS)
    @State private var answered: UInt64 = 0
    #endif

    var body: some View {
        RepoSheet(title: view.title) {
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let browser = view.browser {
                FolderBrowser(view: browser, send: send)
            } else if view.usesPanel {
                OTHStack(spacing: .sm) { Working() }
            }
        } footer: {
            if view.adding { Working() }
            Spacer(minLength: 0)
            CancelButton(send: send)
            if let browser = view.browser {
                Button(browser.chooseLabel) { add(send, .folderChosen(path: browser.path)) }
                    .buttonStyle(.borderedProminent).tint(Tokens.Colors.toneActive)
                    .disabled(!browser.canChoose || view.adding || view.initialise != nil)
            }
        }
        .alert(
            view.initialise?.path ?? "",
            isPresented: Binding(get: { view.initialise != nil }, set: { _ in }),
            presenting: view.initialise
        ) { initialise in
            Button(initialise.confirmLabel) { add(send, .confirmInitialise) }
            Button(initialise.cancelLabel, role: .cancel) { add(send, .cancelInitialise) }
        } message: { initialise in
            Text(initialise.message)
        }
        #if os(macOS)
        // The Mac, on its own daemon, picks a folder with the system panel each time the model
        // asks (a new nonzero `panelRequest`) and answers with the path or a cancel.
        .task(id: view.panelRequest) { await runPanelIfAsked() }
        #endif
    }

    #if os(macOS)
    @MainActor private func runPanelIfAsked() async {
        guard view.usesPanel, view.panelRequest != 0, view.panelRequest != answered else { return }
        answered = view.panelRequest
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = true
        let response = await withCheckedContinuation { continuation in
            panel.begin { continuation.resume(returning: $0) }
        }
        if response == .OK, let url = panel.url {
            add(send, .folderChosen(path: url.path))
        } else {
            add(send, .folderPanelCancelled)
        }
    }
    #endif
}

private struct FolderBrowser: View {
    let view: FolderBrowserView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .sm) {
                if let parent = view.parent {
                    Button { add(send, .browseTo(path: parent)) } label: {
                        Image(systemName: "chevron.backward")
                    }
                    .buttonStyle(.bordered)
                    .accessibilityLabel("Parent folder")
                }
                Text(view.path).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                    .lineLimit(2).truncationMode(.head).textSelection(.enabled)
                Spacer(minLength: 0)
                if view.loading { ProgressView().controlSize(.small) }
            }
            if let error = view.error { Banner(text: error, tone: .danger) }
            if view.entries.isEmpty {
                if let label = view.emptyLabel { muted(label) }
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.entries.enumerated()), id: \.element.path) { index, entry in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            Button { add(send, .browseTo(path: entry.path)) } label: {
                                FolderRow(entry: entry)
                            }
                            .buttonStyle(.plain)
                            .disabled(!entry.canOpen)
                        }
                    }
                }
            }
            if view.truncated, let label = view.truncatedLabel { muted(label) }
        }
    }
}

private struct FolderRow: View {
    let entry: FolderEntryView

    var body: some View {
        OTHStack(spacing: .md) {
            OTVStack(alignment: .leading, spacing: .xxs) {
                OTHStack(spacing: .sm) {
                    Image(systemName: entry.isGitRepository ? "arrow.triangle.branch" : "folder")
                        .foregroundStyle(Tokens.Colors.textMuted)
                    Text(entry.name).otFont(.body, weight: .semibold)
                        .foregroundStyle(entry.hidden ? Tokens.Colors.textMuted : Tokens.Colors.text)
                    if let note = entry.note { SoftPill(text: note, tone: .neutral) }
                }
                if let error = entry.error {
                    Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                }
            }
            OTSpacer(minLength: .sm)
            Image(systemName: "chevron.right").otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

private struct CloneSheet: View {
    let view: CloneView
    let send: (Intent) -> Void

    var body: some View {
        let running = view.progress != nil
        RepoSheet(title: view.title) {
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let already = view.already { AlreadyBlock(view: already, send: send) }
            ForgeChoices(forges: view.forges, loading: view.forgesLoading, noRemote: nil) {
                add(send, .selectForge(forge: $0))
            }
            OwnerPicker(
                owners: view.owners, selected: view.owner, loading: false, all: view.allOwnersLabel
            ) { add(send, .selectOwner(owner: $0)) }
            SyncedField(value: view.query, label: "Search", disabled: running) {
                add(send, .setQuery(text: $0))
            }
            if view.resultsLoading { Working() }
            if view.results.isEmpty {
                if let message = view.resultsMessage { muted(message) }
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.results.enumerated()), id: \.element.fullName) { index, result in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            Button {
                                add(send, .pickRepository(owner: result.owner, name: result.name))
                            } label: { ResultRow(result: result) }
                            .buttonStyle(.plain)
                            .disabled(running)
                        }
                    }
                }
            }
            field("URL") {
                SyncedField(value: view.url, label: "URL", disabled: running) { add(send, .setUrl(text: $0)) }
            }
            DestinationField(
                value: view.destination, isDefault: view.destinationIsDefault, disabled: running, send: send)
            if let progress = view.progress { CloneProgress(view: progress, send: send) }
        } footer: {
            FooterReason(text: view.canClone ? nil : view.cloneDisabledReason)
            CancelButton(send: send)
            Button(view.cloneLabel) { add(send, .startClone) }
                .buttonStyle(.borderedProminent).tint(Tokens.Colors.toneActive)
                .disabled(!view.canClone)
        }
    }
}

private struct ResultRow: View {
    let result: RemoteRepositoryRowView

    var body: some View {
        OTHStack(spacing: .md) {
            Image(systemName: result.selected ? "largecircle.fill.circle" : "circle")
                .foregroundStyle(result.selected ? Tokens.Colors.toneActive : Tokens.Colors.textMuted)
            Text(result.fullName).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                .lineLimit(1).truncationMode(.middle)
            OTSpacer(minLength: .sm)
            SoftPill(text: result.visibilityLabel, tone: .neutral)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

private struct DestinationField: View {
    let value: String
    let isDefault: Bool
    let disabled: Bool
    let send: (Intent) -> Void

    var body: some View {
        field("Destination") {
            SyncedField(
                value: isDefault ? "" : value, placeholder: value, label: "Destination", mono: true,
                disabled: disabled
            ) { add(send, .setDestination(text: $0)) }
        }
    }
}

private struct CloneProgress: View {
    let view: CloneProgressView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text(view.phase).otFont(.body, weight: .semibold)
                .foregroundStyle(view.failed ? Tokens.Colors.toneDanger : Tokens.Colors.text)
            if let percent = view.percent {
                ProgressBar(value: Float(percent) / 100, tone: view.failed ? .danger : .active)
            }
            if !view.output.isEmpty {
                Text(view.output.joined(separator: "\n")).otFont(.mono)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.sm)
                    .background(
                        Tokens.Colors.logBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
            if view.canCancel || view.cancelling {
                Button("Cancel clone") { add(send, .cancelClone) }
                    .buttonStyle(.bordered)
                    .disabled(!view.canCancel || view.cancelling)
            }
        }
    }
}

private struct AlreadyBlock: View {
    let view: AlreadyClonedView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Banner(text: view.message, tone: .warning)
            Text(view.path).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted).textSelection(.enabled)
            Button(view.openLabel) { add(send, .openExisting) }
                .buttonStyle(.borderedProminent).tint(Tokens.Colors.toneActive)
        }
    }
}

private struct NewProjectSheet: View {
    let view: NewProjectView
    let send: (Intent) -> Void

    var body: some View {
        RepoSheet(title: view.title) {
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let incomplete = view.incomplete {
                IncompleteBlock(
                    view: incomplete, canOpen: true,
                    retry: { add(send, .retryPublish) }, open: { add(send, .openExisting) })
            } else {
                field("Name") {
                    SyncedField(value: view.name, label: "Name") { add(send, .setName(text: $0)) }
                }
                DestinationField(
                    value: view.destination, isDefault: view.destinationIsDefault, disabled: view.creating,
                    send: send)
                ForgeChoices(
                    forges: view.forges, loading: view.forgesLoading,
                    noRemote: (view.noRemoteLabel, view.forge == nil)
                ) { add(send, .selectForge(forge: $0)) }
                if view.forge != nil {
                    OwnerPicker(
                        owners: view.owners, selected: view.owner, loading: view.ownersLoading, all: nil
                    ) { add(send, .selectOwner(owner: $0)) }
                    Toggle(isOn: Binding(
                        get: { view.private }, set: { add(send, .setPrivate(private: $0)) }
                    )) { Text(view.privateLabel).otFont(.body) }
                    .disabled(view.creating)
                }
            }
        } footer: {
            FooterReason(text: view.canCreate ? nil : view.createDisabledReason)
            CancelButton(send: send, disabled: view.creating)
            if view.incomplete == nil {
                Button(view.creating ? "Working…" : view.createLabel) { add(send, .createProject) }
                    .buttonStyle(.borderedProminent).tint(Tokens.Colors.toneActive)
                    .disabled(!view.canCreate || view.creating)
            }
        }
    }
}

// MARK: Publish

struct PublishButton: View {
    let view: PublishView
    let send: (Intent) -> Void

    var body: some View {
        Button(view.buttonLabel) { send(.publish(input: .open)) }
            .buttonStyle(.bordered)
            .sheet(isPresented: Binding(
                get: { view.open }, set: { if !$0 && view.open { send(.publish(input: .close)) } }
            )) {
                PublishSheet(view: view, send: send)
            }
    }
}

private struct PublishSheet: View {
    let view: PublishView
    let send: (Intent) -> Void

    private func publish(_ input: PublishInput) { send(.publish(input: input)) }

    var body: some View {
        RepoSheet(title: view.title) {
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let incomplete = view.incomplete {
                IncompleteBlock(
                    view: incomplete, canOpen: false, retry: { publish(.submit) }, open: {})
            } else {
                ForgeChoices(forges: view.forges, loading: view.forgesLoading, noRemote: nil) {
                    if let forge = $0 { publish(.selectForge(forge: forge)) }
                }
                OwnerPicker(
                    owners: view.owners, selected: view.owner, loading: view.ownersLoading, all: nil
                ) { publish(.selectOwner(owner: $0)) }
                field("Name") {
                    SyncedField(value: view.name, label: "Name") { publish(.setName(text: $0)) }
                }
                Toggle(isOn: Binding(
                    get: { view.private }, set: { publish(.setPrivate(private: $0)) }
                )) { Text(view.privateLabel).otFont(.body) }
                .disabled(view.publishing)
            }
        } footer: {
            FooterReason(text: view.canSubmit ? nil : view.submitDisabledReason)
            Button("Cancel") { publish(.close) }.buttonStyle(.bordered).disabled(view.publishing)
                .keyboardShortcut(.cancelAction)
            if view.incomplete == nil {
                Button(view.publishing ? "Working…" : view.submitLabel) { publish(.submit) }
                    .buttonStyle(.borderedProminent).tint(Tokens.Colors.toneActive)
                    .disabled(!view.canSubmit || view.publishing)
            }
        }
    }
}
