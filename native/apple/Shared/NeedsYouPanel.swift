// The Needs-you panel of the threads list (app-core's `NeedsYouView`): one thread that waits on you
// at a time, with previous and next, its question and numbered options or its permission request
// with Allow once and Deny, what the agent did before it asked, a free-text reply and Open thread.
// It sits beside the list on a wide window (folded from its header) and is a sheet on a narrow one
// and on iOS. Which thread, every label, key hint and disabled reason come from the view; this file
// draws it and sends intents. A number key (macOS) sends the intent of the button whose key hint it
// is, as the thread's cards do.

import SwiftUI

struct NeedsYouPanelContent: View {
    let panel: NeedsYouView
    let send: (Intent) -> Void
    /// A sheet: the header's button closes it instead of folding the column.
    let sheet: Bool
    let onHide: () -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            header
            ScrollView {
                OTVStack(alignment: .leading, spacing: .md) {
                    thread
                    request
                    if let before = panel.before {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            Text("Before it asked").otFont(.caption, weight: .semibold)
                            Text(before).otFont(.caption)
                        }
                        .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            footer
        }
        .otPadding(.md)
        .frame(maxHeight: .infinity, alignment: .top)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(panel.title)
    }

    // MARK: Header

    private var header: some View {
        OTHStack(spacing: .sm) {
            Text(panel.title).otFont(.headline).accessibilityAddTraits(.isHeader)
            Text(panel.position)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .monospacedDigit()
            OTSpacer(minLength: .sm)
            OTHStack(spacing: .xs) {
                stepButton(icon: "chevron.up", label: panel.previousLabel, direction: .previous)
                stepButton(icon: "chevron.down", label: panel.nextLabel, direction: .next)
            }
            Button(action: onHide) {
                Image(systemName: sheet ? "xmark" : "chevron.right")
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(sheet ? "Close" : "Hide the Needs you panel")
            .accessibilityLabel(sheet ? "Close" : "Hide the Needs you panel")
        }
    }

    private func stepButton(icon: String, label: String, direction: StepDirection) -> some View {
        Button { send(.needsYouStep(direction: direction)) } label: {
            Image(systemName: icon).contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .disabled(!panel.canStep)
        .help(direction == .next ? "\(label) (\(panel.nextKey))" : label)
        .accessibilityLabel(label)
    }

    // MARK: Thread

    private var thread: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Button { send(.openChat(chatId: panel.chatId)) } label: {
                Text(panel.threadTitle)
                    .otFont(.body, weight: .semibold)
                    .multilineTextAlignment(.leading)
            }
            .buttonStyle(.plain)
            .accessibilityHint("Opens the thread")
            Text([panel.project, panel.agent].compactMap { $0 }.joined(separator: " \u{00B7} "))
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            if let branch = panel.branch {
                Text(branch).otFont(.caption, design: .monospaced).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    // MARK: Request

    @ViewBuilder private var request: some View {
        switch panel.request {
        case .loading:
            ProgressView().frame(maxWidth: .infinity)
        case let .question(view):
            QuestionRequest(view: view, send: send)
        case let .permission(view):
            PermissionRequest(view: view, send: send)
        case let .openToAnswer(text, reason):
            OTVStack(alignment: .leading, spacing: .xs) {
                if !text.isEmpty { Text(text).otFont(.body) }
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    // MARK: Footer

    private var footer: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Divider()
            if let reply = panel.reply {
                ReplyField(reply: reply, send: send).id(reply.requestId)
            }
            Button(panel.openLabel) { send(.openChat(chatId: panel.chatId)) }
        }
    }
}

/// The intent a number key stands for in `panel`'s request, if the key is one of its hints.
func needsYouKeyIntent(_ panel: NeedsYouView, key: String) -> Intent? {
    switch panel.request {
    case let .question(view):
        guard view.canAnswer, let option = view.options.first(where: { $0.keyHint == key }) else { return nil }
        return .needsYouPick(requestId: view.requestId, index: option.index)
    case let .permission(view):
        guard view.canAnswer else { return nil }
        if key == view.allowKey { return .needsYouAllow(requestId: view.requestId) }
        if !view.alwaysKey.isEmpty, key == view.alwaysKey { return .needsYouAlwaysAllow(requestId: view.requestId) }
        if key == view.denyKey { return .needsYouDeny(requestId: view.requestId) }
        return nil
    default:
        return nil
    }
}

private struct QuestionRequest: View {
    let view: NeedsYouQuestionView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .sm) {
                Label {
                    Text(view.title).otFont(.body, weight: .semibold)
                } icon: {
                    Image(systemName: "questionmark.circle.fill")
                }
                .foregroundStyle(OTTheme.toneActive)
                OTSpacer(minLength: .sm)
                if !view.waitingLabel.isEmpty {
                    Text(view.waitingLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            if let header = view.header {
                Text(header).otFont(.caption, weight: .semibold).foregroundStyle(OTTheme.toneActive)
            }
            Text(view.question)
                .otFont(.body, weight: .semibold)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(view.options, id: \.index) { option in
                optionRow(option)
            }
            if view.options.contains(where: { $0.keyHint != nil }) {
                Text(view.keyHint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let reason = view.disabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(OTTheme.wash, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(OTTheme.outline))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Question from the agent")
    }

    private func optionRow(_ option: NeedsYouOptionView) -> some View {
        Button { send(.needsYouPick(requestId: view.requestId, index: option.index)) } label: {
            OTHStack(spacing: .sm) {
                #if os(macOS)
                if let key = option.keyHint { Keycap(text: key).accessibilityLabel("Key \(key)") }
                #endif
                OTVStack(alignment: .leading, spacing: .xxs) {
                    Text(option.label).otFont(.body)
                    if let description = option.description {
                        Text(description).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                OTSpacer(minLength: .sm)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .otPadding(.sm)
            .background(Tokens.Colors.surface, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!view.canAnswer)
    }
}

private struct PermissionRequest: View {
    let view: NeedsYouPermissionView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                Label {
                    Text(view.title).otFont(.body, weight: .semibold)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill")
                }
                .foregroundStyle(Tokens.Colors.toneWarning)
                OTSpacer(minLength: .sm)
                if !view.waitingLabel.isEmpty {
                    Text(view.waitingLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            if !view.command.isEmpty {
                Text(view.command)
                    .otFont(.mono, design: .monospaced)
                    .foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.sm)
                    .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
            if !view.why.isEmpty {
                Text(view.why).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            OTHStack(spacing: .sm) {
                Button { send(.needsYouAllow(requestId: view.requestId)) } label: {
                    OTHStack(spacing: .xs) {
                        Text(view.allowLabel)
                        #if os(macOS)
                        Keycap(text: view.allowKey)
                        #endif
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(OTTheme.toneActive)
                .disabled(!view.canAnswer)
                .accessibilityHint("Key \(view.allowKey)")
                Button { send(.needsYouDeny(requestId: view.requestId)) } label: {
                    OTHStack(spacing: .xs) {
                        Text(view.denyLabel)
                        #if os(macOS)
                        Keycap(text: view.denyKey)
                        #endif
                    }
                }
                .buttonStyle(.bordered)
                .disabled(!view.canAnswer)
                .accessibilityHint("Key \(view.denyKey)")
            }
            if !view.alwaysLabel.isEmpty {
                Button { send(.needsYouAlwaysAllow(requestId: view.requestId)) } label: {
                    OTHStack(spacing: .xs) {
                        Text(view.alwaysLabel)
                        #if os(macOS)
                        Keycap(text: view.alwaysKey)
                        #endif
                    }
                }
                .buttonStyle(.bordered)
                .disabled(!view.canAnswer)
                .accessibilityHint("Key \(view.alwaysKey)")
            }
            if let reason = view.disabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.wash), in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.outline)))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Permission request")
    }
}

/// The free-text reply. Its text stays here until it is sent; a new request is a new view (its id),
/// so an old draft never answers the next request.
private struct ReplyField: View {
    let reply: NeedsYouReplyView
    let send: (Intent) -> Void
    @State private var text = ""

    private var canSend: Bool {
        reply.canSend && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(reply.label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            TextField(reply.placeholder, text: $text, axis: .vertical)
                .lineLimit(3...6)
                .otField()
                .disabled(!reply.canSend)
                .help(reply.disabledReason ?? "")
                .accessibilityLabel("Reply to the thread")
            OTHStack(spacing: .sm) {
                OTSpacer(minLength: .sm)
                Button(reply.sendLabel) {
                    send(.needsYouReply(requestId: reply.requestId, text: text))
                    text = ""
                }
                .buttonStyle(.borderedProminent)
                .tint(OTTheme.toneActive)
                .disabled(!canSend)
            }
        }
    }
}
