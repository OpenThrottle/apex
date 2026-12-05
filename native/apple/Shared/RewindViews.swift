// Rewinding a conversation to before one of its messages (OT plan a2a61f62): the quiet Rewind action
// under a turn, the marker row a rewind leaves in the thread, and the confirmation sheet with what
// each repository would lose and the two boxes a risky rewind needs ticked. The `RewindView` says
// what is shown and whether Rewind is allowed; these views draw it.

import SwiftUI

/// A turn's Rewind (or Undo this rewind) action: quiet, under the turn.
struct RewindActionButton: View {
    let turn: TurnView
    let send: (Intent) -> Void

    var body: some View {
        if !turn.rewindLabel.isEmpty && !turn.isRunning {
            OTVStack(alignment: .leading, spacing: .xxs) {
                Button(turn.rewindLabel) { send(.rewind(input: .start(turnId: turn.id))) }
                    .buttonStyle(.borderless)
                    .otFont(.caption)
                    .disabled(!turn.canRewind)
                    .otDisabledHelp(
                        enabled: turn.canRewind, reason: turn.rewindDisabledReason)
                if !turn.canRewind { TouchReasons(reasons: [turn.rewindDisabledReason]) }
            }
        }
    }
}

/// A rewind's marker: not a message to the agent, a rule across the thread saying where it was
/// rewound, with the undo beside it.
struct RewindMarkerRow: View {
    let turn: TurnView
    let send: (Intent) -> Void

    private var text: String {
        turn.promptSegments.map { segment in
            switch segment {
            case let .text(text): text
            case let .fileMention(_, label, _): label
            }
        }.joined()
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                line
                Text(text)
                    .otFont(.caption, weight: .medium)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .multilineTextAlignment(.center)
                    .fixedSize()
                line
            }
            RewindActionButton(turn: turn, send: send)
                .frame(maxWidth: .infinity)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(text)
    }

    private var line: some View {
        Rectangle().fill(Tokens.Colors.border).frame(height: 1)
    }
}

/// The confirmation, while a rewind is under way.
struct RewindSheet: View {
    let view: RewindView
    let send: (Intent) -> Void

    private func rewind(_ input: RewindInput) { send(.rewind(input: input)) }

    private var busy: Bool { view.stage == .loading || view.stage == .working }
    private var done: Bool { view.stage == .done }

    var body: some View {
        RepoSheet(title: view.title) {
            if let result = view.result {
                RewindResultBlock(result: result)
            } else {
                if let blocked = view.blocked { Banner(text: blocked, tone: .warning) }
                if let error = view.error { Banner(text: error, tone: .danger) }
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.repos.enumerated()), id: \.element.path) { index, repo in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            RewindRepoRow(repo: repo)
                        }
                    }
                }
                if let note = view.note {
                    Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if view.requiresDropPushed {
                    Toggle(view.dropPushedLabel, isOn: Binding(
                        get: { view.dropPushed }, set: { rewind(.setDropPushed(value: $0)) }
                    ))
                    .otFont(.body)
                }
                if view.requiresPrimaryCheckouts {
                    Toggle(view.primaryCheckoutsLabel, isOn: Binding(
                        get: { view.primaryCheckouts }, set: { rewind(.setPrimaryCheckouts(value: $0)) }
                    ))
                    .otFont(.body)
                }
            }
        } footer: {
            switch view.stage {
            case .loading: working("Reading what would change…")
            case .working: working("Rewinding…")
            case .confirm, .done: EmptyView()
            }
            Spacer(minLength: 0)
            Button(done ? "Close" : "Cancel") { rewind(.cancel) }
                .buttonStyle(.bordered)
                .disabled(view.stage == .working)
                .keyboardShortcut(.cancelAction)
            if !done {
                Button("Rewind") { rewind(.confirm) }
                    .buttonStyle(.borderedProminent).tint(OTTheme.toneActive)
                    .disabled(!view.canConfirm || busy)
                    .otDisabledHelp(enabled: view.canConfirm, reason: view.confirmDisabledReason)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            #if os(iOS)
            if !done, !view.canConfirm, let reason = view.confirmDisabledReason {
                Text(reason)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.horizontal, .lg)
                    .otPadding(.bottom, .sm)
                    .background(Tokens.Colors.surface)
            }
            #endif
        }
    }

    private func working(_ text: String) -> some View {
        OTHStack(spacing: .sm) {
            ProgressView().controlSize(.small)
            Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
    }
}

private struct RewindRepoRow: View {
    let repo: RewindRepoView

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Text(repo.name).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                .help(repo.path)
            Text("\(repo.filesLabel) · \(repo.commitsLabel)")
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            ForEach(Array(repo.warnings.enumerated()), id: \.offset) { _, warning in
                Text(warning).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(Array(repo.outsideChanges.enumerated()), id: \.offset) { _, path in
                Text(path).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                    .truncationMode(.head)
            }
            if let problem = repo.problem {
                Text(problem).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .accessibilityElement(children: .combine)
    }
}

private struct RewindResultBlock: View {
    let result: RewindResultView

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            // A failed undo is an error; a rewind that did not apply stays a plain headline.
            Banner(text: result.headline, tone: result.undoFailed ? .danger : .success)
            if let message = result.message {
                Text(message).otFont(.body).foregroundStyle(Tokens.Colors.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Card {
                VStack(spacing: 0) {
                    ForEach(Array(result.repos.enumerated()), id: \.element.path) { index, repo in
                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                        OTHStack(alignment: .top, spacing: .md) {
                            OTVStack(alignment: .leading, spacing: .xxs) {
                                Text(repo.name).otFont(.body, weight: .semibold)
                                    .foregroundStyle(Tokens.Colors.text)
                                if let error = repo.error {
                                    Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                                }
                            }
                            OTSpacer(minLength: .sm)
                            Text(repo.statusLabel).otFont(.caption, weight: .semibold)
                                .foregroundStyle(
                                    repo.restored ? Tokens.Colors.toneSuccess : Tokens.Colors.toneDanger)
                        }
                        .otPadding(.vertical, .sm)
                        .otPadding(.horizontal, .md)
                    }
                }
            }
        }
    }
}
