// The changes review (the threads UX round): on a wide window the open Changes panel becomes three
// panes, the conversation in a fixed column, the file list (tabs, repositories, directories, files,
// each repository's Commit, Push and Open pull request) and the selected file's diff. app-core's
// `ChangesReviewView` carries the tabs, the grouping, the selection, "4 of 9" and whether there is a
// previous or next file; these views draw it and send `ChangesInput`s. On a tablet the sheet shows
// the same list and the diff as its detail page.

import SwiftUI

/// The file list and the diff side by side, with J and K stepping through the files.
struct ChangesReviewPanes: View {
    let view: ChangesView
    let review: ChangesReviewView
    /// The file list's width, from the review's [`ReviewWidths`].
    let filesWidth: CGFloat
    let send: (Intent) -> Void
    @FocusState private var focused: Bool

    private func step(_ direction: StepDirection) {
        guard let selected = review.selected else { return }
        switch direction {
        case .previous where selected.canPrevious, .next where selected.canNext:
            send(.changes(input: .stepFile(direction: direction)))
        default: break
        }
    }

    var body: some View {
        OTHStack(spacing: .xxs) {
            ReviewFileList(view: view, review: review, send: send, onSelect: { focused = true })
                .frame(width: filesWidth)
                .clipped()
            Divider()
            ReviewDiffPane(review: review, groups: view.groups.count, send: send)
                .frame(maxWidth: .infinity)
                .clipped()
        }
        .background(Tokens.Colors.surface)
        .focusable()
        .focused($focused)
        .focusEffectDisabled()
        .onAppear { focused = true }
        // The panes take the keyboard when clicked (a click on a row or the diff), so J and K never
        // steal a letter from the composer's field.
        .simultaneousGesture(TapGesture().onEnded { focused = true })
        .onKeyPress(characters: CharacterSet(charactersIn: "jk"), phases: .down) { press in
            guard press.modifiers.isEmpty else { return .ignored }
            step(press.characters == "k" ? .previous : .next)
            return .handled
        }
        // V marks the shown file looked at, or takes the mark off.
        .onKeyPress(characters: CharacterSet(charactersIn: "v"), phases: .down) { press in
            guard press.modifiers.isEmpty, review.selected?.canMark == true else { return .ignored }
            send(.changes(input: .toggleSelectedLookedAt))
            return .handled
        }
        // Esc goes back to the conversation before it would stop a running turn.
        .background {
            Button("Back to the conversation") { send(.changes(input: .setOpen(open: false))) }
                .keyboardShortcut(.cancelAction)
                .opacity(0)
                .frame(width: 0, height: 0)
                .accessibilityHidden(true)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Changes review")
    }
}

// MARK: - File list

/// Tabs, the files by repository and directory, and the footer with the summary and Ship all.
struct ReviewFileList: View {
    let view: ChangesView
    let review: ChangesReviewView
    let send: (Intent) -> Void
    /// Called after a file row was picked (the tablet's sheet pushes the diff).
    var onSelect: () -> Void = {}

    private var tabs: [UnderlineTabView] {
        review.tabs.map { UnderlineTabView(label: $0.label, count: $0.count, countLabel: $0.count.map { String($0) }, selected: $0.selected, dot: nil) }
    }

    var body: some View {
        VStack(spacing: 0) {
            OTHStack(spacing: .sm) {
                UnderlineTabs(label: "Files to review", tabs: tabs) { index in
                    guard review.tabs.indices.contains(index) else { return }
                    send(.changes(input: .setBase(base: review.tabs[index].base)))
                }
                if view.loading {
                    ProgressView().controlSize(.small).accessibilityLabel("Loading changes")
                }
            }
            .otPadding(.horizontal, .md)
            ScrollView {
                OTVStack(alignment: .leading, spacing: .md) {
                    if let error = view.error { Banner(text: error, tone: .danger) }
                    if let message = view.emptyMessage {
                        Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                    ForEach(review.repositories, id: \.key) { repository in
                        ReviewRepositorySection(
                            repository: repository,
                            group: view.groups.first(where: { $0.key == repository.key }),
                            send: send, onSelect: onSelect
                        )
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .otPadding(.md)
            }
            Divider()
            OTVStack(alignment: .leading, spacing: .sm) {
                ReviewProgressBar(progress: review.progress)
                Text(view.summary).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                ChangesControls(view: view, send: send, showBase: false)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .otPadding(.md)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Changed files")
    }
}

private struct ReviewRepositorySection: View {
    let repository: ReviewRepositoryView
    let group: ChangeGroupView?
    let send: (Intent) -> Void
    let onSelect: () -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            if repository.showHeading {
                OTHStack(spacing: .sm) {
                    Text(repository.name).otFont(.body, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.text).lineLimit(1)
                    SoftPill(text: repository.branchLabel, tone: .neutral).lineLimit(1)
                    OTSpacer(minLength: .sm)
                    DiffCount(value: repository.additions, added: true)
                    DiffCount(value: repository.deletions, added: false)
                }
                .accessibilityElement(children: .combine)
            }
            if let group {
                if let note = group.note {
                    Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                }
                if let error = group.error { Banner(text: error, tone: .danger) }
            }
            ForEach(repository.dirs, id: \.label) { dir in
                OTVStack(alignment: .leading, spacing: .xxs) {
                    Text(dir.label).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1).truncationMode(.head)
                        .help(dir.label)
                    ForEach(dir.files, id: \.path) { file in
                        ReviewFileRow(file: file, send: send, onSelect: onSelect)
                    }
                }
            }
            if let group { ChangeGroupTail(group: group, send: send) }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(repository.name)
    }
}

private struct ReviewFileRow: View {
    let file: ReviewFileView
    let send: (Intent) -> Void
    let onSelect: () -> Void

    var body: some View {
        OTHStack(spacing: .xs) {
            Button { send(.changes(input: .toggleLookedAt(key: file.key, path: file.path))) } label: {
                Image(systemName: file.lookedAt ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(file.lookedAt ? Tokens.Colors.toneSuccess : Tokens.Colors.textMuted)
            }
            .buttonStyle(.plain)
            .disabled(!file.canMark)
            .help(file.checkLabel)
            .accessibilityLabel("\(file.checkLabel): \(file.path)")
            selectButton
        }
    }

    private var selectButton: some View {
        Button {
            send(.changes(input: .selectFile(key: file.key, path: file.path)))
            onSelect()
        } label: {
            OTHStack(spacing: .sm) {
                Text(file.name).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                    .lineLimit(1).truncationMode(.middle)
                OTSpacer(minLength: .sm)
                if !file.binary {
                    DiffCount(value: file.additions, added: true)
                    DiffCount(value: file.deletions, added: false)
                }
            }
            .otPadding(.vertical, .xs)
            .otPadding(.horizontal, .sm)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                file.selected ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("\(file.path) \u{b7} \(file.kindLabel)")
        .accessibilityLabel("\(file.path), \(file.kindLabel)")
        .accessibilityAddTraits(file.selected ? .isSelected : [])
    }
}

// MARK: - Diff

/// The selected file: its header with "N of M" and the previous and next buttons, then its hunks
/// (only these are in the view, so choosing a file draws one diff).
struct ReviewDiffPane: View {
    let review: ChangesReviewView
    let groups: Int
    let send: (Intent) -> Void

    var body: some View {
        VStack(spacing: 0) {
            if let file = review.selected {
                header(file)
                Divider()
                ScrollView {
                    OTVStack(alignment: .leading, spacing: .sm) {
                        if file.hunks.isEmpty {
                            Text(file.binary ? "Binary file: no text diff." : "No text changes to show.")
                                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        } else {
                            DiffView(hunks: file.hunks, label: file.path, onPick: { hunk, line in
                                send(.changes(input: .pickCommentLine(hunk: hunk, line: line)))
                            })
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.md)
                }
                // Keyed by file, so the next file's diff starts at its top.
                .id("\(file.key)/\(file.path)")
                ReviewCommentBox(comment: file.comment, send: send)
            } else {
                Text("No files to review.").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            #if os(macOS)
            Divider()
            keys
            #endif
        }
        .background(Tokens.Colors.surface)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Diff")
    }

    private func header(_ file: ReviewSelectedView) -> some View {
        OTHStack(spacing: .md) {
            OTVStack(alignment: .leading, spacing: .xxs) {
                Text(file.path).otFont(.mono, weight: .medium).foregroundStyle(Tokens.Colors.text)
                    .lineLimit(1).truncationMode(.head)
                    .help(file.path)
                OTHStack(spacing: .sm) {
                    if let original = file.originalPath {
                        Text("from \(original)").otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                    }
                    Text("\(file.kindLabel) \u{b7} \(file.positionLabel)"
                        + (groups > 1 ? " \u{b7} \(file.repositoryName)" : ""))
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                    if !file.binary {
                        DiffCount(value: file.additions, added: true)
                        DiffCount(value: file.deletions, added: false)
                    }
                }
            }
            OTSpacer(minLength: .sm)
            Button { send(.changes(input: .toggleSelectedLookedAt)) } label: {
                Label(file.markLabel, systemImage: file.lookedAt ? "checkmark" : "")
                    .labelStyle(.titleAndIcon)
            }
            .buttonStyle(.bordered)
            .disabled(!file.canMark)
            .help("\(file.markLabel) (\(file.markShortcut))")
            Button { send(.changes(input: .stepFile(direction: .previous))) } label: {
                Image(systemName: "chevron.up")
            }
            .buttonStyle(.bordered)
            .disabled(!file.canPrevious)
            .help("Previous file (K)")
            .accessibilityLabel("Previous file")
            Button { send(.changes(input: .stepFile(direction: .next))) } label: {
                Image(systemName: "chevron.down")
            }
            .buttonStyle(.bordered)
            .disabled(!file.canNext)
            .help("Next file (J)")
            .accessibilityLabel("Next file")
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
    }

    #if os(macOS)
    private var keys: some View {
        OTHStack(spacing: .md) {
            OTHStack(spacing: .xs) {
                Text("Previous / next file")
                Keycap(text: "K")
                Keycap(text: "J")
            }
            OTHStack(spacing: .xs) {
                Text("Mark looked at")
                Keycap(text: "V")
            }
            OTSpacer(minLength: .md)
            OTHStack(spacing: .xs) {
                Text("Back to the conversation")
                Keycap(text: "Esc")
            }
        }
        .otFont(.caption)
        .foregroundStyle(Tokens.Colors.textMuted)
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .accessibilityHidden(true)
    }
    #endif
}

// MARK: - Looked at and line comments

/// "Looked at 3 of 9 files" over a bar filled to app-core's percent.
struct ReviewProgressBar: View {
    let progress: ReviewProgressView

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Text(progress.label)
                OTSpacer(minLength: .sm)
                Text(progress.countLabel)
            }
            .otFont(.caption)
            .foregroundStyle(Tokens.Colors.textMuted)
            ProgressView(value: Double(progress.percent), total: 100)
                .tint(Tokens.Colors.toneSuccess)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(progress.label) \(progress.countLabel)")
    }
}

/// The comment field under the diff: the picked `file:line`, the text, and Add to message, which
/// puts the comment (with the file and line quoted) in the composer's draft.
struct ReviewCommentBox: View {
    let comment: ReviewCommentView
    let send: (Intent) -> Void
    @State private var text = ""

    var body: some View {
        OTHStack(spacing: .sm) {
            if let target = comment.target {
                Text(target).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                    .lineLimit(1).truncationMode(.head)
                    .otPadding(.horizontal, .sm)
                    .background(Tokens.Colors.border, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
            TextField(comment.placeholder, text: $text)
                .textFieldStyle(.plain)
                .otFont(.body)
                .onSubmit(submit)
                .onChange(of: text) { _, new in
                    if new != comment.text { send(.changes(input: .setCommentText(text: new))) }
                }
                .onChange(of: comment.text) { _, new in if new != text { text = new } }
                .accessibilityLabel("Comment on this line")
            Button(comment.submitLabel, action: submit)
                .buttonStyle(.bordered)
                .disabled(!comment.canSubmit)
                .help(comment.submitDisabledReason ?? "")
        }
        .otPadding(.sm)
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
        .otPadding(.horizontal, .md)
        .otPadding(.bottom, .md)
        .onAppear { text = comment.text }
    }

    private func submit() {
        if comment.canSubmit { send(.changes(input: .submitComment)) }
    }
}
