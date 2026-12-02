// One conversation (ADR-24): the thread of turns, the run-phase strip with Stop, the queue strip and
// the composer. Views are thin over the app-core `ChatView` (ADR-22): they draw what it carries and
// send intents; which buttons are enabled, what the send button says and why something is disabled
// all come from the model.

import SwiftUI

struct ChatScreen: View {
    let view: ChatView
    let send: (Intent) -> Void
    /// Whether the daemon is reachable. A phone offline shows cached chats read-only (ADR-16).
    var online = true

    private var readOnly: Bool {
        #if os(iOS)
        !online
        #else
        false
        #endif
    }

    var body: some View {
        VStack(spacing: 0) {
            ChatThread(view: view, send: send)
            if readOnly {
                Divider()
                Label("You are offline. Cached threads are read-only.", systemImage: "icloud.slash")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity)
                    .otPadding(.md)
            } else {
                if view.phase != .idle || view.canStop {
                    PhaseStrip(view: view, send: send)
                }
                if !view.queued.isEmpty {
                    QueueStrip(view: view, send: send)
                }
                Divider()
                ChatComposer(composer: view.composer, send: send, focusRequest: view.focusComposer)
                    .id(view.chatId ?? "new")
            }
        }
        .background(Tokens.Colors.surface)
        #if os(iOS)
        .toolbar {
            if view.drawer != nil {
                ToolbarItem(placement: .primaryAction) {
                    ChatDrawerToggle(open: view.drawerOpen) { send(.toggleChatDrawer) }
                }
            }
        }
        .sheet(isPresented: view.drawer == nil ? .constant(false) : view.drawerBinding(send: send)) {
            if let drawer = view.drawer {
                NavigationStack {
                    ChatDrawer(view: drawer)
                        .navigationTitle("Session details")
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) {
                                Button("Done") { send(.toggleChatDrawer) }
                            }
                        }
                }
                .presentationDetents([.medium, .large])
            }
        }
        #endif
    }
}

// MARK: - Thread

private struct ChatThread: View {
    let view: ChatView
    let send: (Intent) -> Void

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                OTLazyVStack(alignment: .leading, spacing: .xl) {
                    if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                    if view.canLoadEarlier || view.loadingEarlier {
                        if view.loadingEarlier {
                            ProgressView().frame(maxWidth: .infinity)
                        } else {
                            Button("Load earlier") { send(.loadEarlierTurns) }
                                .buttonStyle(.borderless)
                                .otFont(.body)
                                .frame(maxWidth: .infinity)
                        }
                    }
                    if view.turns.isEmpty {
                        if view.loading {
                            ProgressView().frame(maxWidth: .infinity).otPadding(.xl)
                        } else {
                            EmptyState(
                                icon: "bubble.left.and.bubble.right",
                                text: view.emptyMessage ?? "Ask the agent anything. It runs in the targets you pick below."
                            )
                        }
                    }
                    ForEach(view.turns, id: \.id) { turn in
                        TurnBlock(turn: turn, send: send).id(turn.id)
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .otPadding(.lg)
                .otMaxWidth(.reading)
                .frame(maxWidth: .infinity)
            }
            .defaultScrollAnchor(.bottom)
            .onChange(of: view.turns) { _, _ in
                if view.phase != .idle { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .onChange(of: view.turns.count) { _, _ in
                withAnimation { proxy.scrollTo("bottom", anchor: .bottom) }
            }
        }
    }
}

private struct TurnBlock: View {
    let turn: TurnView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            HStack {
                OTSpacer(minLength: .xl)
                Text(turn.prompt)
                    .otFont(.body)
                    .foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
                    .otPadding(.vertical, .md)
                    .otPadding(.horizontal, .md)
                    .background(
                        Tokens.Colors.toneActive.opacity(0.12),
                        in: RoundedRectangle(cornerRadius: Tokens.Radius.md)
                    )
            }
            ForEach(Array(turn.items.enumerated()), id: \.offset) { _, item in
                ItemView(item: item, turnId: turn.id, send: send)
            }
            if let streaming = turn.streaming {
                MarkdownView(doc: streaming)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let failure = turn.failure {
                OTVStack(alignment: .leading, spacing: .sm) {
                    Banner(text: failure, tone: .danger)
                    if turn.canRetry || turn.retryDisabledReason != nil {
                        OTHStack(spacing: .sm) {
                            Button { send(.retryTurn(turnId: turn.id)) } label: {
                                Label("Retry", systemImage: "arrow.clockwise")
                            }
                            .disabled(!turn.canRetry)
                            if !turn.canRetry, let reason = turn.retryDisabledReason {
                                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            }
                        }
                    }
                }
            }
            footer
        }
    }

    @ViewBuilder
    private var footer: some View {
        let showStatus = turn.isRunning || turn.tone == .danger || turn.tone == .warning
        if showStatus || turn.usage != nil || turn.billedAccount != nil {
            OTHStack(spacing: .sm) {
                if showStatus { SoftPill(text: turn.statusLabel, tone: turn.tone) }
                if let usage = turn.usage {
                    Text(usage.label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                if let account = turn.billedAccount {
                    Label(account, systemImage: "person.crop.circle")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .help("Billed to \(account)")
                }
            }
        }
    }
}

private struct ItemView: View {
    let item: TurnItemView
    /// The turn the item belongs to; a permission answer names it.
    let turnId: String
    let send: (Intent) -> Void

    var body: some View {
        switch item {
        case let .text(doc):
            MarkdownView(doc: doc).frame(maxWidth: .infinity, alignment: .leading)
        case let .thinking(text):
            DisclosureGroup {
                Text(text)
                    .otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.top, .xs)
            } label: {
                Label("Thinking", systemImage: "brain")
                    .otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
        case let .tools(_, label, calls):
            OTVStack(alignment: .leading, spacing: .xs) {
                if calls.count > 1 {
                    Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                ForEach(calls, id: \.id) { ToolCallRow(call: $0) }
            }
        case let .permissionDenied(tool, message):
            Label {
                Text("\(tool): \(message)").otFont(.body)
            } icon: {
                Image(systemName: "hand.raised.fill")
            }
            .foregroundStyle(Tokens.Colors.toneWarning)
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                Tokens.Colors.toneWarning.opacity(0.12),
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
        case let .warning(message):
            Label {
                Text(message).otFont(.body)
            } icon: {
                Image(systemName: "exclamationmark.triangle.fill")
            }
            .foregroundStyle(Tokens.Colors.toneWarning)
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                Tokens.Colors.toneWarning.opacity(0.12),
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
        case let .permissionPrompt(requestId, tool, summary, input, reason, blockedPath, inFlight, canRespond):
            PermissionCard(
                tool: tool, summary: summary, input: input, reason: reason, blockedPath: blockedPath,
                inFlight: inFlight, canRespond: canRespond
            ) { choice in
                send(.answerPermission(turnId: turnId, requestId: requestId, choice: choice, message: nil))
            }
        case let .permissionResolved(tool, summary, outcome, message):
            PermissionResolvedRow(tool: tool, summary: summary, outcome: outcome, message: message)
        }
    }
}

/// A tool call the agent is waiting on. Deny sends no message; there is no allow-always. No default or
/// cancel shortcut: Esc is the chat's Stop key and Return sends the composer, so the card is tap/click
/// only on both platforms.
private struct PermissionCard: View {
    let tool: String
    let summary: String
    let input: String
    let reason: String?
    let blockedPath: String?
    let inFlight: Bool
    let canRespond: Bool
    let answer: (PermissionChoice) -> Void
    @State private var expanded = false

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Label {
                Text("Allow \(tool)?").otFont(.body, weight: .semibold)
            } icon: {
                Image(systemName: "exclamationmark.triangle.fill")
            }
            .foregroundStyle(Tokens.Colors.toneWarning)
            if !summary.isEmpty {
                Text(summary)
                    .otFont(.mono, design: tool == "Bash" ? .monospaced : .default)
                    .foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.sm)
                    .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
            if let reason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let blockedPath {
                Text("Needs access to \(blockedPath)").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            Button(expanded ? "Hide full input" : "Show full input") { expanded.toggle() }
                .buttonStyle(.borderless)
                .otFont(.caption)
            if expanded {
                ScrollView(.horizontal) {
                    Text(input)
                        .otFont(.mono)
                        .foregroundStyle(Tokens.Colors.text)
                        .textSelection(.enabled)
                        .fixedSize()
                        .otPadding(.sm)
                }
                .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
            OTHStack(spacing: .sm) {
                if inFlight {
                    Text("Sending\u{2026}").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                #if os(iOS)
                // Two full-width, tall buttons on the phone, side by side.
                button("Deny", .deny).buttonStyle(.bordered).frame(maxWidth: .infinity)
                button("Allow", .allow).buttonStyle(.borderedProminent).frame(maxWidth: .infinity)
                #else
                OTSpacer(minLength: .sm)
                button("Deny", .deny).buttonStyle(.bordered)
                button("Allow", .allow).buttonStyle(.borderedProminent)
                #endif
            }
        }
        .otPadding(.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Tokens.Colors.toneWarning.opacity(0.06), in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.toneWarning.opacity(0.6)))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Permission request for \(tool)")
    }

    private func button(_ title: String, _ choice: PermissionChoice) -> some View {
        Button { answer(choice) } label: {
            Text(title)
                #if os(iOS)
                .frame(maxWidth: .infinity, minHeight: 36)
                #endif
        }
        .disabled(!canRespond)
        #if os(iOS)
        .controlSize(.large)
        #endif
    }
}

private struct PermissionResolvedRow: View {
    let tool: String
    let summary: String
    let outcome: PermissionOutcome
    let message: String?

    var body: some View {
        let (verb, icon): (String, String) = switch outcome {
        case .allowed: ("Allowed", "checkmark")
        case .denied: ("Denied", "minus.circle")
        case .cancelled: ("Cancelled", "stop.circle")
        case .interrupted: ("Interrupted", "clock")
        }
        let firstLine = summary.split(separator: "\n", omittingEmptySubsequences: false).first.map(String.init) ?? ""
        Label {
            Text("\(verb) \(tool): \(firstLine)" + (message.map { " \u{2014} \($0)" } ?? ""))
                .otFont(.caption)
        } icon: {
            Image(systemName: icon)
        }
        .foregroundStyle(Tokens.Colors.textMuted)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

extension ToolCategory {
    var icon: String {
        switch self {
        case .command: "terminal"
        case .edit: "pencil"
        case .read: "doc.text"
        case .search: "magnifyingglass"
        case .web: "globe"
        case .other: "wrench.and.screwdriver"
        }
    }
}

private struct ToolCallRow: View {
    let call: ToolCallView

    var body: some View {
        DisclosureGroup {
            OTVStack(alignment: .leading, spacing: .sm) {
                CodeBlock(title: "Input", text: call.input, tone: nil)
                if let output = call.output {
                    CodeBlock(title: "Output", text: output, tone: call.isError ? .danger : nil)
                }
            }
            .otPadding(.top, .xs)
        } label: {
            OTHStack(spacing: .sm) {
                Image(systemName: call.category.icon)
                    .frame(width: 18)
                    .foregroundStyle(Tokens.Colors.textMuted)
                Text(call.name).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                Text(call.summary)
                    .otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                    .truncationMode(.middle)
                OTSpacer(minLength: .sm)
                status
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
    }

    @ViewBuilder
    private var status: some View {
        if call.pending {
            ProgressView().controlSize(.small)
        } else if call.isError {
            SoftPill(text: "Failed", tone: .danger)
        } else {
            Image(systemName: "checkmark.circle.fill")
                .foregroundStyle(Tokens.Colors.toneSuccess)
                .accessibilityLabel("Done")
        }
    }
}

private struct CodeBlock: View {
    let title: String
    let text: String
    let tone: Tone?

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Text(title).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            ScrollView {
                Text(text)
                    .otFont(.mono)
                    .foregroundStyle(tone?.color ?? Tokens.Colors.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.sm)
            }
            .frame(maxHeight: 200)
            .fixedSize(horizontal: false, vertical: true)
            .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        }
    }
}

// MARK: - Run phase and queue

private struct PhaseStrip: View {
    let view: ChatView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            if view.phase != .idle {
                ProgressView().controlSize(.small)
                Text(view.phaseLabel).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            Spacer()
            Button { send(.stopChat) } label: { Label("Stop", systemImage: "stop.fill") }
                .disabled(!view.canStop)
                .help(view.stopDisabledReason ?? "Stop the running turn (Esc)")
                .keyboardShortcut(.cancelAction)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .lg)
        .otMaxWidth(.reading)
        .frame(maxWidth: .infinity)
    }
}

private struct QueueStrip: View {
    let view: ChatView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text("Queued").otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            ForEach(view.queued, id: \.id) { QueuedRow(turn: $0, send: send) }
            if let note = view.queueNote {
                Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.horizontal, .lg)
        .otPadding(.bottom, .sm)
        .otMaxWidth(.reading, alignment: .leading)
        .frame(maxWidth: .infinity)
    }
}

private struct QueuedRow: View {
    let turn: QueuedTurnView
    let send: (Intent) -> Void

    @State private var editing = false
    @State private var draft = ""

    var body: some View {
        OTHStack(spacing: .sm) {
            Image(systemName: "clock").foregroundStyle(Tokens.Colors.textMuted)
            if editing {
                TextField("Message", text: $draft, axis: .vertical)
                    .otFont(.body)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit(save)
                Button("Save", action: save).buttonStyle(.borderless)
                Button("Cancel") { editing = false }.buttonStyle(.borderless)
            } else {
                Text(turn.prompt)
                    .otFont(.body)
                    .lineLimit(2)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button { draft = turn.prompt; editing = true } label: {
                    Image(systemName: "pencil")
                }
                .disabled(!turn.canEdit)
                .help("Edit")
                .accessibilityLabel("Edit queued message")
                Button { send(.sendQueuedTurnNow(turnId: turn.id)) } label: {
                    Image(systemName: "arrow.up.circle")
                }
                .disabled(!turn.canSendNow)
                .help(turn.disabledReason ?? "Send now")
                .accessibilityLabel("Send now")
                Button { send(.removeQueuedTurn(turnId: turn.id)) } label: {
                    Image(systemName: "xmark.circle")
                }
                .disabled(!turn.canRemove)
                .help("Remove")
                .accessibilityLabel("Remove from queue")
            }
        }
        .buttonStyle(.borderless)
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
    }

    private func save() {
        let prompt = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        editing = false
        if !prompt.isEmpty, prompt != turn.prompt {
            send(.editQueuedTurn(turnId: turn.id, prompt: prompt))
        }
    }
}
