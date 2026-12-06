// A conversation's changes, one group per repository (OT plan a2a61f62): files and their hunks, a
// commit message and Commit, Push and Open pull request for each repository, and Ship all with the
// draft switch on top. Which button works, why one does not and every label come from `ChangesView`;
// the only local state is whether the panel is open. On the Mac it folds open between the thread and
// the composer; on a phone it is a sheet.

import SwiftUI

struct ChangesPanel: View {
    let view: ChangesView
    let send: (Intent) -> Void

    private func changes(_ input: ChangesInput) { send(.changes(input: input)) }

    var body: some View {
        content
            .task {
                guard ProcessInfo.processInfo.environment["OT_APP_CHANGES"] == "open" else { return }
                // A sheet asked for as the screen appears is dropped: wait for the push to settle.
                try? await Task.sleep(nanoseconds: 2_500_000_000)
                changes(.setOpen(open: true))
            }
    }

    @ViewBuilder private var content: some View {
        if view.visible {
            VStack(spacing: 0) {
                #if os(macOS)
                // The review (a wide window) is drawn beside the conversation instead of here.
                if view.review == nil {
                    Divider()
                    bar
                    if view.open {
                        Divider()
                        ScrollView {
                            ChangesBody(view: view, send: send)
                                .otPadding(.md)
                        }
                        .frame(maxHeight: scale(420))
                    }
                }
                #else
                Divider()
                bar
                #endif
            }
            #if os(iOS)
            .sheet(isPresented: Binding(
                get: { view.open }, set: { changes(.setOpen(open: $0)) }
            )) {
                ChangesSheet(view: view, send: send)
            }
            #endif
        }
    }

    private let scale = OTScale()

    private var bar: some View {
        Button { changes(.setOpen(open: !view.open)) } label: {
            OTHStack(spacing: .sm) {
                #if os(macOS)
                Image(systemName: view.open ? "chevron.down" : "chevron.right")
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
        .accessibilityValue(view.open ? "Expanded" : "Collapsed")
    }
}

#if os(iOS)
/// The phone's and tablet's changes sheet. A tablet (regular width) has the review: the tabs and
/// the file list, a file opening its diff with the previous and next buttons. A phone has none, so
/// it keeps the panel's groups.
private struct ChangesSheet: View {
    let view: ChangesView
    let send: (Intent) -> Void
    @State private var showDiff = false

    var body: some View {
        NavigationStack {
            Group {
                if let review = view.review {
                    ReviewFileList(view: view, review: review, send: send, onSelect: { showDiff = true })
                        .navigationDestination(isPresented: $showDiff) {
                            ReviewDiffPane(review: review, groups: view.groups.count, send: send)
                                .navigationTitle("Diff")
                                .navigationBarTitleDisplayMode(.inline)
                        }
                } else {
                    ScrollView {
                        ChangesBody(view: view, send: send)
                            .otPadding(.md)
                    }
                }
            }
            .background(Tokens.Colors.surface)
            .navigationTitle("Changes")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { send(.changes(input: .setOpen(open: false))) }
                }
            }
        }
    }
}
#endif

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
        ChangesControls(view: view, send: send, showBase: true)
    }
}

/// Compare against (the panel only: the review has tabs), refresh, the draft switch and Ship all.
struct ChangesControls: View {
    let view: ChangesView
    let send: (Intent) -> Void
    let showBase: Bool
    private let scale = OTScale()

    private func changes(_ input: ChangesInput) { send(.changes(input: input)) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            WrapLayout(spacing: scale(.md)) {
                if showBase, !view.baseOptions.isEmpty {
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
                        ChangeGroupTail(group: group, send: send)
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
}

/// What follows a repository's files: the size note, the commit message with Commit, Push and Open
/// pull request, the pull request link and the last result. The panel's card and the review's file
/// list both draw it under a repository's files.
struct ChangeGroupTail: View {
    let group: ChangeGroupView
    let send: (Intent) -> Void
    @Environment(\.openURL) private var openURL
    private let scale = OTScale()

    private func changes(_ input: ChangesInput) { send(.changes(input: input)) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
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
                    if file.lookedAt {
                        Image(systemName: "checkmark.circle.fill")
                            .foregroundStyle(Tokens.Colors.toneSuccess)
                            .accessibilityLabel("Looked at")
                    }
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
            if file.expanded { DiffView(hunks: file.hunks, label: file.path) }
        }
    }
}

/// A file's hunks. The lines keep their length and scroll sideways inside the container.
struct DiffView: View {
    let hunks: [DiffHunkView]
    let label: String
    /// Set where a line can be picked for a comment (the review): the hunk and line indices.
    var onPick: ((UInt32, UInt32) -> Void)?

    var body: some View {
        ScrollView(.horizontal) {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(Array(hunks.enumerated()), id: \.offset) { hunkIndex, hunk in
                    Text(hunk.header)
                        .otFont(.mono)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize()
                        .otPadding(.horizontal, .sm)
                    ForEach(Array(hunk.lines.enumerated()), id: \.offset) { lineIndex, line in
                        DiffLine(line: line, onPick: onPick.map { pick in
                            { pick(UInt32(hunkIndex), UInt32(lineIndex)) }
                        })
                    }
                }
            }
            .frame(minWidth: 0, alignment: .leading)
        }
        .background(Tokens.Colors.inputBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
        .accessibilityLabel("Diff of \(label)")
    }
}

private struct DiffLine: View {
    let line: DiffLineView
    var onPick: (() -> Void)?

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

    private var number: String {
        (line.newLine ?? line.oldLine).map(String.init) ?? ""
    }

    var body: some View {
        OTHStack(spacing: .sm) {
            if let onPick {
                Button(action: onPick) {
                    Text(number).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                        .frame(minWidth: 32, alignment: .trailing)
                }
                .buttonStyle(.plain)
                .help("Comment on this line")
                .accessibilityLabel("Comment on line \(number)")
            }
            Text("\(marker) \(line.text)")
                .otFont(.mono)
                .foregroundStyle(Tokens.Colors.text)
                .fixedSize()
        }
            .otPadding(.horizontal, .sm)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background((tint ?? .clear).opacity(0.16))
            .overlay {
                if line.picked { Rectangle().stroke(OTTheme.toneActive) }
            }
            .accessibilityLabel("\(line.kind == .added ? "Added" : line.kind == .removed ? "Removed" : "Unchanged"): \(line.text)")
    }
}
