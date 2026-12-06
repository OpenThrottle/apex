// The new thread page (the threads UX round): what a thread not started shows in place of an empty
// conversation. A heading and a line under it, the composer with its setup strip (Works in,
// Worktree, Agent, Access: the composer's own pickers, so a send uses what the cells show), the
// issue staged for the thread, then "Start from an issue" and "Pick a thread back up". app-core's
// `NewThreadView` decides every label, value, disabled reason, which cards show and their rows;
// these views draw it and send `Intent.startThreadFromIssue`, `.clearThreadIssue` and `.openChat`.
// Reading order is the keyboard order: the field, the bar, the four cells, then the cards' rows.

import SwiftUI

struct NewThreadPage: View {
    let view: ChatView
    let page: NewThreadView
    let send: (Intent) -> Void
    let online: Bool
    /// A phone offline shows cached threads read-only: no composer.
    let readOnly: Bool
    @Binding var composerFocused: Bool

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(page.heading).otFont(.title).foregroundStyle(Tokens.Colors.text)
                        .accessibilityAddTraits(.isHeader)
                    Text(page.subheading).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !online {
                    Label("You are offline. Threads are read-only until the daemon is back.",
                          systemImage: "icloud.slash")
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                if !readOnly {
                    WorktreePromptsStrip(prompts: view.worktreePrompts, send: send)
                    if let staged = page.stagedIssue { StagedIssueChip(staged: staged, send: send) }
                    ComposerSlot(
                        composer: view.composer, focusRequest: view.focusComposer,
                        fieldFocus: $composerFocused, setup: page.setup, send: send
                    )
                    .equatable()
                    .id(view.chatId ?? "new")
                    .reportsToastInset("composer")
                }
                if let issues = page.issues {
                    NewThreadCard(heading: issues.heading) {
                        ForEach(Array(issues.rows.enumerated()), id: \.element.key) { index, row in
                            NewThreadRow(
                                mark: .issue, title: row.title, key: row.displayKey, trailing: nil,
                                divider: index > 0
                            ) { send(.startThreadFromIssue(key: row.key)) }
                        }
                    }
                }
                if let recent = page.recent {
                    NewThreadCard(heading: recent.heading) {
                        ForEach(Array(recent.rows.enumerated()), id: \.element.chatId) { index, row in
                            NewThreadRow(
                                mark: .thread, title: row.title, key: nil, trailing: row.when,
                                divider: index > 0
                            ) { send(.openChat(chatId: row.chatId)) }
                        }
                    }
                }
            }
            .otMaxWidth(.reading)
            .frame(maxWidth: .infinity)
            .otPadding(.lg)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Tokens.Colors.surface)
    }
}

/// The issue staged for the thread: a chip above the field with a way to drop it.
private struct StagedIssueChip: View {
    let staged: StagedIssueView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            OTHStack(spacing: .sm) {
                Text(staged.displayKey).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                Text(staged.title).otFont(.body).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                Button { send(.clearThreadIssue) } label: {
                    Image(systemName: "xmark").otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                .buttonStyle(.plain)
                .help(staged.removeLabel)
                .accessibilityLabel(staged.removeLabel)
            }
            .otPadding(.vertical, .xs)
            .otPadding(.horizontal, .sm)
            .background(OTTheme.toneActive.opacity(Tokens.Opacity.selection), in: Capsule())
            .help(staged.title)
            Text(staged.note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            OTSpacer(minLength: .sm)
        }
        .accessibilityElement(children: .contain)
    }
}

private struct NewThreadCard<Rows: View>: View {
    let heading: String
    @ViewBuilder var rows: Rows

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(heading).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityAddTraits(.isHeader)
            Card {
                VStack(spacing: 0) { rows }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(heading)
    }
}

private struct NewThreadRow: View {
    enum Mark { case issue, thread }
    let mark: Mark
    let title: String
    let key: String?
    let trailing: String?
    let divider: Bool
    let action: () -> Void

    var body: some View {
        if divider { Divider().overlay(Tokens.Colors.border) }
        Button(action: action) {
            OTHStack(spacing: .sm) {
                Circle()
                    .fill(mark == .issue ? OTTheme.toneActive : Tokens.Colors.textMuted)
                    .frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                    .accessibilityHidden(true)
                if let key { Text(key).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted) }
                Text(title).otFont(.body).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                OTSpacer(minLength: .sm)
                if let trailing {
                    Text(trailing).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(title)
        .accessibilityLabel([key, title, trailing].compactMap { $0 }.joined(separator: ", "))
    }
}
