// A conversation's changes, one group per repository (OT plan a2a61f62): files and their hunks, a
// commit message and Commit, Push and Open pull request for each repository, and Ship all with the
// draft switch on top. Which button works, why one does not and every label come from `ChangesView`;
// the only local state is whether the panel is open. On the Mac it folds open between the thread and
// the composer; on a phone it is a sheet.

import SwiftUI

struct ChangesPanel: View {
    let view: ChangesView
    let send: (Intent) -> Void
    /// `OT_APP_CHANGES=open` opens the panel at launch, as the Dioxus app does (screenshots).
    @State private var open = false

    var body: some View {
        content
            .task {
                guard ProcessInfo.processInfo.environment["OT_APP_CHANGES"] == "open" else { return }
                // A sheet asked for as the screen appears is dropped: wait for the push to settle.
                try? await Task.sleep(nanoseconds: 2_500_000_000)
                open = true
            }
    }

    @ViewBuilder private var content: some View {
        if view.visible {
            VStack(spacing: 0) {
                Divider()
                bar
                #if os(macOS)
                if open {
                    Divider()
                    ScrollView {
                        ChangesBody(view: view, send: send)
                            .otPadding(.md)
                    }
                    .frame(maxHeight: scale(420))
                }
                #endif
            }
            #if os(iOS)
            .sheet(isPresented: $open) {
                NavigationStack {
                    ScrollView {
                        ChangesBody(view: view, send: send)
                            .otPadding(.md)
                    }
                    .background(Tokens.Colors.surface)
                    .navigationTitle("Changes")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) {
                            Button("Done") { open = false }
                        }
                    }
                }
            }
            #endif
        }
    }

    private let scale = OTScale()

    private var bar: some View {
        Button { open.toggle() } label: {
            OTHStack(spacing: .sm) {
                #if os(macOS)
                Image(systemName: open ? "chevron.down" : "chevron.right")
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityHidden(true)
                #endif
                Text("Changes").otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    .fixedSize()
                Text(view.summary).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                if view.additions > 0 || view.deletions > 0 {
                    DiffCount(value: view.additions, added: true)
                    DiffCount(value: view.deletions, added: false)
                }
                if view.loading { ProgressView().controlSize(.small) }
                Spacer(minLength: 0)
                #if os(iOS)
                Image(systemName: "chevron.up")
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityHidden(true)
                #endif
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Changes, \(view.summary)")
        .accessibilityAddTraits(.isButton)
        .accessibilityValue(open ? "Expanded" : "Collapsed")
    }
}

/// The controls, then a card per repository.
private struct ChangesBody: View {
    let view: ChangesView
    let send: (Intent) -> Void
    private let scale = OTScale()

    private func changes(_ input: ChangesInput) { send(.changes(input: input)) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            controls
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let message = view.emptyMessage {
                Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.groups, id: \.key) { group in
                ChangeGroupCard(group: group, send: send)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var controls: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            WrapLayout(spacing: scale(.md)) {
                if !view.baseOptions.isEmpty {
                    Picker("Compare against", selection: Binding(
                        get: { view.baseOptions.first(where: \.selected)?.base ?? view.base },
                        set: { changes(.setBase(base: $0)) }
                    )) {
                        ForEach(view.baseOptions, id: \.base) { option in
                            Text(option.label).tag(option.base)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .fixedSize()
                }
                Button { changes(.refresh) } label: { Image(systemName: "arrow.clockwise") }
                    .buttonStyle(.bordered)
                    .accessibilityLabel("Refresh changes")
                    .help("Refresh changes")
                Toggle("Open as draft", isOn: Binding(
                    get: { view.draft }, set: { changes(.setDraft(draft: $0)) }
                ))
                .otFont(.caption)
                .fixedSize()
                .accessibilityLabel("Open pull requests as drafts")
                Button(view.shipping ? "Shipping…" : "Ship all") { changes(.shipAll) }
                    .buttonStyle(.borderedProminent).tint(OTTheme.toneActive)
                    .disabled(!view.canShipAll)
                    .otDisabledHelp(enabled: view.canShipAll, reason: view.shipAllDisabledReason)
            }
            if !view.canShipAll { TouchReasons(reasons: [view.shipAllDisabledReason]) }
        }
    }
}

private struct ChangeGroupCard: View {
    let group: ChangeGroupView
    let send: (Intent) -> Void
    @Environment(\.openURL) private var openURL
    private let scale = OTScale()

    private func changes(_ input: ChangesInput) { send(.changes(input: input)) }

    var body: some View {
        Card {
            VStack(spacing: 0) {
                head
                if group.expanded {
                    Divider().overlay(Tokens.Colors.border)
                    OTVStack(alignment: .leading, spacing: .sm) {
                        if let note = group.note {
                            Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                        }
                        if let error = group.error { Banner(text: error, tone: .danger) }
                        ForEach(group.files, id: \.path) { file in
                            ChangedFileRow(groupKey: group.key, file: file, send: send)
                        }
                        if group.truncated {
                            Text("Some of the diff is left out for size.")
                                .otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                        }
                        if group.checkoutId != nil { actions }
                        if let pr = group.pullRequest, let url = URL(string: pr.url) {
                            Button(pr.label) { openURL(url) }
                                .buttonStyle(.borderless)
                                .help(pr.url)
                        }
                        if let result = group.result { resultBlock(result) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.md)
                }
            }
        }
    }

    private var head: some View {
        Button { changes(.toggleGroup(key: group.key)) } label: {
            OTHStack(spacing: .sm) {
                Image(systemName: group.expanded ? "chevron.down" : "chevron.right")
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityHidden(true)
                Text(group.name).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    .lineLimit(1)
                SoftPill(text: group.branchLabel, tone: .neutral).lineLimit(1)
                if let sync = group.syncLabel {
                    Text(sync).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                }
                Spacer(minLength: 0)
                Text(group.filesLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                DiffCount(value: group.additions, added: true)
                DiffCount(value: group.deletions, added: false)
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(.isButton)
        .accessibilityValue(group.expanded ? "Expanded" : "Collapsed")
    }

    private var actions: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            CommitMessageField(group: group) { changes(.setCommitMessage(key: group.key, text: $0)) }
            WrapLayout(spacing: scale(.sm)) {
                Button("Commit") { changes(.commit(key: group.key)) }
                    .buttonStyle(.bordered)
                    .disabled(!group.canCommit)
                    .otDisabledHelp(enabled: group.canCommit, reason: group.commitDisabledReason)
                Button("Push") { changes(.push(key: group.key)) }
                    .buttonStyle(.bordered)
                    .disabled(!group.canPush)
                    .otDisabledHelp(enabled: group.canPush, reason: group.pushDisabledReason)
                Button("Open pull request") { changes(.openPullRequest(key: group.key)) }
                    .buttonStyle(.bordered)
                    .disabled(!group.canOpenPullRequest)
                    .otDisabledHelp(
                        enabled: group.canOpenPullRequest, reason: group.pullRequestDisabledReason)
                if let busy = group.busy {
                    OTHStack(spacing: .sm) {
                        ProgressView().controlSize(.small)
                        Text(busy).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
            }
            TouchReasons(reasons: [
                group.canCommit ? nil : group.commitDisabledReason,
                group.canPush ? nil : group.pushDisabledReason,
                group.canOpenPullRequest ? nil : group.pullRequestDisabledReason,
            ])
        }
    }

    private func resultBlock(_ result: GroupResultView) -> some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            ForEach(Array(result.lines.enumerated()), id: \.offset) { _, line in
                Text(line).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let error = result.error { Banner(text: error, tone: .danger) }
            ForEach(Array(result.warnings.enumerated()), id: \.offset) { _, warning in
                Text(warning).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
            }
            Button("Dismiss") { changes(.dismissResult(key: group.key)) }
                .buttonStyle(.borderless)
        }
        .accessibilityElement(children: .contain)
    }
}

/// The commit message: held locally while typing, and sent to the model on each change.
private struct CommitMessageField: View {
    let group: ChangeGroupView
    let onChange: (String) -> Void
    @State private var text: String

    init(group: ChangeGroupView, onChange: @escaping (String) -> Void) {
        self.group = group
        self.onChange = onChange
        _text = State(initialValue: group.commitMessage)
    }

    var body: some View {
        TextField(group.commitPlaceholder, text: $text)
            .otField()
            .autocorrectionDisabled()
            #if os(iOS)
            .textInputAutocapitalization(.sentences)
            #endif
            .disabled(group.busy != nil)
            .accessibilityLabel("Commit message for \(group.name)")
            .onChange(of: text) { _, new in if new != group.commitMessage { onChange(new) } }
            .onChange(of: group.commitMessage) { _, new in if new != text { text = new } }
    }
}

private struct ChangedFileRow: View {
    let groupKey: String
    let file: ChangedFileView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Button { send(.changes(input: .toggleFile(key: groupKey, path: file.path))) } label: {
                OTHStack(spacing: .sm) {
                    Image(systemName: file.expanded ? "chevron.down" : "chevron.right")
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .opacity(file.hasHunks ? 1 : 0)
                        .accessibilityHidden(true)
                    SoftPill(text: file.kindLabel, tone: .neutral)
                    Text(file.path).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1).truncationMode(.head)
                    if let original = file.originalPath {
                        Text("from \(original)").otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                    }
                    Spacer(minLength: 0)
                    if !file.binary {
                        DiffCount(value: file.additions, added: true)
                        DiffCount(value: file.deletions, added: false)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!file.hasHunks)
            .help(file.path)
            .accessibilityValue(file.hasHunks ? (file.expanded ? "Expanded" : "Collapsed") : "")
            if file.expanded { DiffView(file: file) }
        }
    }
}

/// A file's hunks. The lines keep their length and scroll sideways inside the container.
private struct DiffView: View {
    let file: ChangedFileView

    var body: some View {
        ScrollView(.horizontal) {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(file.hunks.enumerated()), id: \.offset) { _, hunk in
                    Text(hunk.header)
                        .otFont(.mono)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize()
                        .otPadding(.horizontal, .sm)
                    ForEach(Array(hunk.lines.enumerated()), id: \.offset) { _, line in
                        DiffLine(line: line)
                    }
                }
            }
            .frame(minWidth: 0, alignment: .leading)
        }
        .background(Tokens.Colors.inputBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
        .accessibilityLabel("Diff of \(file.path)")
    }
}

private struct DiffLine: View {
    let line: DiffLineView

    private var marker: String {
        switch line.kind {
        case .added: "+"
        case .removed: "\u{2212}"
        case .context: " "
        }
    }

    private var tint: Color? {
        switch line.kind {
        case .added: Tokens.Colors.toneSuccess
        case .removed: Tokens.Colors.toneDanger
        case .context: nil
        }
    }

    var body: some View {
        Text("\(marker) \(line.text)")
            .otFont(.mono)
            .foregroundStyle(Tokens.Colors.text)
            .fixedSize()
            .otPadding(.horizontal, .sm)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background((tint ?? .clear).opacity(0.16))
            .accessibilityLabel("\(line.kind == .added ? "Added" : line.kind == .removed ? "Removed" : "Unchanged"): \(line.text)")
    }
}
