// One conversation (ADR-24): the thread of turns, the run-phase strip with Stop, the queue strip and
// the composer. Views are thin over the app-core `ChatView` (ADR-22): they draw what it carries and
// send intents; which buttons are enabled, what the send button says and why something is disabled
// all come from the model.

import SwiftUI

struct ChatScreen: View {
    @ByReference var view: ChatView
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

    @Environment(\.openURL) private var openURL
    /// The last link a sandboxed surface asked to open that was opened.
    @State private var openedLink: UInt64?

    var body: some View {
        VStack(spacing: 0) {
            ChatThread(view: view, send: send)
                // On its own node: the drawer's sheet below sits on the stack, and two sheets on
                // one view fight over presentation.
                .sheet(isPresented: Binding(
                    get: { view.rewind != nil },
                    set: { if !$0 && view.rewind != nil { send(.rewind(input: .cancel)) } }
                )) {
                    if let rewind = view.rewind { RewindSheet(view: rewind, send: send) }
                }
            ChangesPanel(view: view.changes, send: send)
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
                WorktreePromptsStrip(prompts: view.worktreePrompts, send: send)
                ThreadRepositoriesBar(view: view.threadRepositories, send: send)
                if !view.linkedIssues.isEmpty {
                    LinkedIssueChips(chips: view.linkedIssues, hint: view.linkedIssuesHint, send: send)
                }
                if let bar = view.archived {
                    ArchivedBar(bar: bar, chatId: view.chatId, send: send)
                        .reportsToastInset("composer")
                } else {
                    ComposerSlot(composer: view.composer, focusRequest: view.focusComposer, send: send)
                        .equatable()
                        .id(view.chatId ?? "new")
                        .reportsToastInset("composer")
                }
            }
        }
        .background(Tokens.Colors.surface)
        // A link a sandboxed surface asked to open (app-core checked it is http, https or mailto),
        // once per token: one asked for before this screen appeared is not opened again.
        .onAppear { openedLink = view.openLink?.token }
        .onChange(of: view.openLink?.token) { _, token in
            guard let link = view.openLink, token != openedLink, let url = URL(string: link.url) else { return }
            openedLink = token
            openURL(url)
        }
        .toolbar {
            if !view.sessionActions.isEmpty && !readOnly {
                ToolbarItem(placement: .primaryAction) {
                    SessionMenu(actions: view.sessionActions, send: send)
                }
            }
            if !view.copyActions.isEmpty {
                ToolbarItem(placement: .primaryAction) {
                    Menu {
                        ForEach(view.copyActions, id: \.label) { action in
                            Button(action.label) { send(.copyText(text: action.text, label: action.toastLabel)) }
                        }
                    } label: {
                        Label("Copy link", systemImage: "link")
                    }
                    .help("Copy a link to this thread")
                }
            }
        }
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
                    ChatDrawer(view: drawer, send: send)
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

/// An archived chat's composer, replaced: why it cannot send, and a way back.
private struct ArchivedBar: View {
    let bar: ArchivedBarView
    let chatId: String?
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .md) {
            Text(bar.message)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
            Spacer(minLength: 0)
            Button(bar.actionLabel) {
                if let chatId { send(.unarchiveChat(chatId: chatId)) }
            }
            .otFont(.body, weight: .semibold)
            .buttonStyle(.borderedProminent)
            .disabled(chatId == nil)
        }
        .otPadding(.md)
        .accessibilityElement(children: .contain)
    }
}

/// The composer, redrawn only when its own value changes: a streamed transcript chunk leaves it
/// (and its pop-up menus) alone.
private struct ComposerSlot: View, Equatable {
    let composer: ComposerView
    let focusRequest: UInt64
    let send: (Intent) -> Void

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.composer == rhs.composer && lhs.focusRequest == rhs.focusRequest
    }

    var body: some View {
        ChatComposer(composer: composer, send: send, focusRequest: focusRequest)
    }
}

// MARK: - Agent sessions

/// The chat menu's session entries: clear, compact and restart. A disabled entry stays, with why.
private struct SessionMenu: View {
    let actions: [SessionActionView]
    let send: (Intent) -> Void

    var body: some View {
        Menu {
            ForEach(actions, id: \.label) { action in
                Button {
                    send(.runSessionCommand(command: action.command))
                } label: {
                    Label(action.label, systemImage: action.command.symbol)
                }
                .disabled(!action.enabled)
                .help(action.disabledReason ?? "")
            }
        } label: {
            Label("Agent session", systemImage: "arrow.triangle.2.circlepath")
        }
        .help("Clear, compact or restart the agent session")
    }
}

extension SessionCommand {
    var symbol: String {
        switch self {
        case .clear: "eraser"
        case .compact: "rectangle.compress.vertical"
        case .restart: "arrow.clockwise"
        }
    }
}

/// A line across the thread where a new agent session begins, with a compaction's summary folded
/// away beneath it.
private struct SessionDividerRow: View {
    let divider: SessionDividerView
    @State private var expanded = false

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                line
                Label(divider.label, systemImage: symbol)
                    .otFont(.caption, weight: .medium)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize()
                line
            }
            if let summary = divider.summary {
                DisclosureGroup("Summary", isExpanded: $expanded) {
                    Text(summary)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .otPadding(.top, .sm)
                }
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var line: some View {
        Rectangle().fill(Tokens.Colors.border).frame(height: 1)
    }

    private var symbol: String {
        switch divider.kind {
        case .cleared: "eraser"
        case .restarted: "arrow.clockwise"
        case .compacted: "rectangle.compress.vertical"
        }
    }
}

// MARK: - Thread

struct ChatThread: View {
    @ByReference var view: ChatView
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
                                icon: "bubble.left",
                                text: view.emptyMessage ?? "Ask the agent anything. It runs in the targets you pick below."
                            )
                        }
                    }
                    ForEach(view.turns, id: \.id) { turn in
                        if let divider = turn.divider { SessionDividerRow(divider: divider) }
                        // Equatable: while a reply streams, only the turn whose value changed redraws.
                        TurnBlock(turn: turn, send: send).equatable().id(turn.id)
                    }
                    if let divider = view.trailingDivider { SessionDividerRow(divider: divider) }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .otPadding(.lg)
                .otMaxWidth(.reading)
                .frame(maxWidth: .infinity)
            }
            .defaultScrollAnchor(.bottom)
            // Pinned to the bottom while a reply streams. Only the last turn grows, so it alone is
            // compared (not the whole transcript), and nothing scrolls animated mid-stream: an
            // animation would run frames of its own on top of every push.
            .onChange(of: view.turns.last) { _, _ in
                if view.phase != .idle { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .onChange(of: view.turns.count) { _, _ in
                if view.phase == .idle {
                    withAnimation { proxy.scrollTo("bottom", anchor: .bottom) }
                } else {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
        }
    }
}

/// One turn. Equatable on its value alone (`send` always does the same thing), so a finished turn's
/// body is skipped while another turn streams.
private struct TurnBlock: View, Equatable {
    let turn: TurnView
    let send: (Intent) -> Void

    static func == (lhs: Self, rhs: Self) -> Bool { lhs.turn == rhs.turn }

    var body: some View {
        if turn.isRewindMarker {
            RewindMarkerRow(turn: turn, send: send)
        } else {
            content
        }
    }

    private var content: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            HStack {
                OTSpacer(minLength: .xl)
                PromptBubble(prompt: turn.prompt, segments: turn.promptSegments, send: send)
            }
            // Items only ever append to a turn, so an item's offset names it for the turn's life.
            ForEach(Array(turn.items.enumerated()), id: \.offset) { _, item in
                ItemView(item: item, turnId: turn.id, send: send).equatable()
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
            RewindActionButton(turn: turn, send: send)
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

/// Equatable on its value, like `TurnBlock`: the running turn's finished items skip a redraw.
private struct ItemView: View, Equatable {
    let item: TurnItemView
    /// The turn the item belongs to; a permission answer names it.
    let turnId: String
    let send: (Intent) -> Void
    @Environment(\.colorScheme) private var colorScheme

    static func == (lhs: Self, rhs: Self) -> Bool { lhs.item == rhs.item && lhs.turnId == rhs.turnId }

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
                Tokens.Colors.toneWarning.opacity(Tokens.Opacity.selection),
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
                Tokens.Colors.toneWarning.opacity(Tokens.Opacity.selection),
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
        case let .visual(id, _, label, html):
            SandboxedHTMLView(content: html, label: label) { json in
                send(.surfaceMessage(callId: id, json: json, dark: colorScheme == .dark))
            }
        case let .app(id, label, state, outbox):
            AppSurface(id: id, label: label, state: state, outbox: outbox) { json in
                send(.surfaceMessage(callId: id, json: json, dark: colorScheme == .dark))
            }
        case let .permissionPrompt(requestId, tool, summary, input, reason, blockedPath, inFlight, canRespond):
            PermissionCard(
                tool: tool, summary: summary, input: input, reason: reason, blockedPath: blockedPath,
                inFlight: inFlight, canRespond: canRespond, denyReason: true
            ) { choice, message in
                send(.answerPermission(turnId: turnId, requestId: requestId, choice: choice, message: message))
            }
        case let .appAsk(callId, ask, canRespond):
            PermissionCard(
                tool: ask.action, summary: ask.summary, input: ask.input, reason: ask.asker,
                blockedPath: nil, inFlight: false, canRespond: canRespond, denyReason: false
            ) { choice, _ in
                send(.answerAppAsk(callId: callId, askId: ask.askId, choice: choice))
            }
        case let .appAskDecided(decided):
            PermissionResolvedRow(
                tool: decided.action, summary: decided.summary, outcome: decided.outcome, message: nil
            )
        case let .permissionResolved(tool, summary, outcome, message):
            PermissionResolvedRow(tool: tool, summary: summary, outcome: outcome, message: message)
        case let .questionPrompt(requestId, questions, inFlight, canRespond):
            QuestionCard(questions: questions, inFlight: inFlight, canRespond: canRespond) { answers in
                send(.answerQuestion(turnId: turnId, requestId: requestId, answers: answers))
            }
            .id(requestId)
        case let .questionResolved(replies, outcome):
            QuestionResolvedRows(replies: replies, outcome: outcome)
        case let .child(chatId, title, detail):
            ChildCard(title: title, detail: detail) { send(openChatIntent(chatId)) }
        case let .childAsk(childChatId, _, childTurnId, requestId, label, summary, isQuestion, outcome, inFlight, canRespond):
            if let outcome {
                Label {
                    Text("\(outcome): \(label) \u{2014} \(summary)").otFont(.caption).lineLimit(1)
                } icon: {
                    Image(systemName: outcome == "Allowed" || outcome == "Answered" ? "checkmark" : "minus.circle")
                }
                .foregroundStyle(Tokens.Colors.textMuted)
                .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                ChildAskCard(
                    label: label, summary: summary, isQuestion: isQuestion, inFlight: inFlight,
                    canRespond: canRespond, open: { send(openChatIntent(childChatId)) }
                ) { choice in
                    send(.answerChildPermission(
                        childChatId: childChatId, childTurnId: childTurnId, requestId: requestId, choice: choice
                    ))
                }
            }
        }
    }
}

/// Opens a delegated chat (plan 01a2344c): beside the list on the Mac, over it on the phone.
func openChatIntent(_ chatId: String) -> Intent {
    #if os(macOS)
    .selectChat(chatId: chatId)
    #else
    .openChat(chatId: chatId)
    #endif
}

/// A chat the agent delegated (plan 01a2344c): a card that opens it.
private struct ChildCard: View {
    let title: String
    let detail: String
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            OTHStack(spacing: .sm) {
                Image(systemName: "person.2")
                    .foregroundStyle(Tokens.Colors.textMuted)
                OTVStack(alignment: .leading, spacing: .xxs) {
                    Text(title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                    Text(detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                }
                OTSpacer(minLength: .sm)
                Text("Open").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                Image(systemName: "chevron.right").foregroundStyle(Tokens.Colors.textMuted)
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Tokens.Colors.surface, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).strokeBorder(Tokens.Colors.border))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Open delegated thread \(title)")
    }
}

/// A delegated chat's open prompt or question, bubbled up into this thread (plan 01a2344c): a tool
/// prompt is answered here; a question opens the child, where it is answered.
private struct ChildAskCard: View {
    let label: String
    let summary: String
    let isQuestion: Bool
    let inFlight: Bool
    let canRespond: Bool
    let open: () -> Void
    let answer: (PermissionChoice) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Label {
                Text(label).otFont(.body, weight: .semibold)
            } icon: {
                Image(systemName: "exclamationmark.triangle.fill")
            }
            .foregroundStyle(Tokens.Colors.toneWarning)
            if !summary.isEmpty {
                Text(summary)
                    .otFont(.mono, design: isQuestion ? .default : .monospaced)
                    .foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.sm)
                    .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
            OTHStack(spacing: .sm) {
                if inFlight {
                    Text("Sending\u{2026}").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTSpacer(minLength: .sm)
                if isQuestion {
                    Button("Open to answer", action: open).buttonStyle(.borderedProminent)
                } else {
                    Button("Open", action: open).buttonStyle(.borderless)
                    Button("Deny") { answer(.deny) }.buttonStyle(.bordered).disabled(!canRespond)
                    Button("Allow") { answer(.allow) }.buttonStyle(.borderedProminent).disabled(!canRespond)
                }
            }
        }
        .otPadding(.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.wash), in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.outline)))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
    }
}

/// The MCP App a tool call shows (plan 01a2344c), right below the call: loading, unavailable, or the
/// app in its sandboxed surface, framed when it asks to be.
private struct AppSurface: View {
    let id: String
    let label: String
    let state: AppSurfaceView
    let outbox: [String]
    let onMessage: (String) -> Void

    var body: some View {
        switch state {
        case .loading:
            Label { Text("Loading the app…") } icon: { ProgressView().controlSize(.small) }
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .frame(maxWidth: .infinity, alignment: .leading)
        case let .unavailable(message):
            Label(message, systemImage: "exclamationmark.triangle")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .frame(maxWidth: .infinity, alignment: .leading)
        case let .ready(html, border):
            SandboxedHTMLView(content: html, label: label, onMessage: onMessage, outbox: outbox)
                .clipShape(RoundedRectangle(cornerRadius: border ? Tokens.Radius.md : 0))
                .overlay {
                    if border {
                        RoundedRectangle(cornerRadius: Tokens.Radius.md)
                            .strokeBorder(Tokens.Colors.border)
                    }
                }
        }
    }
}

/// A tool call the agent is waiting on; there is no allow-always. With `denyReason`, an optional
/// one-line reason field goes to the agent with a deny (blank sends none): Return in it denies, and Esc
/// in it is swallowed so it never stops the chat. Otherwise no default or cancel shortcut: Esc is the
/// chat's Stop key and Return sends the composer, so the buttons are tap/click only on both platforms.
private struct PermissionCard: View {
    let tool: String
    let summary: String
    let input: String
    let reason: String?
    let blockedPath: String?
    let inFlight: Bool
    let canRespond: Bool
    let denyReason: Bool
    /// The choice, and the reason to send with a deny (nil when blank or allowing).
    let answer: (PermissionChoice, String?) -> Void
    @State private var expanded = false
    @State private var message = ""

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
            if denyReason {
                TextField("Reason, if you deny (optional)", text: $message)
                    .otField()
                    .submitLabel(.send)
                    .onSubmit { if canRespond { respond(.deny) } }
                    .onKeyPress(.escape) { .handled }
                    .disabled(!canRespond)
                    .accessibilityLabel("Reason for denying \(tool), optional")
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
        .background(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.wash), in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.outline)))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Permission request for \(tool)")
    }

    private func respond(_ choice: PermissionChoice) {
        let text = message.trimmingCharacters(in: .whitespacesAndNewlines)
        answer(choice, choice == .deny && !text.isEmpty ? text : nil)
    }

    private func button(_ title: String, _ choice: PermissionChoice) -> some View {
        Button { respond(choice) } label: {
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

/// A clarifying question the agent is waiting on, under any access mode. Each question offers its
/// options as rows (one pick, or several for a multi-select question) and a field for the user's own
/// words; Answer is enabled once every question has an answer, and Skip tells the agent no answer
/// came. Tap/click only, like the permission card: Esc stops the chat and Return sends the composer.
private struct QuestionCard: View {
    let questions: [QuestionView]
    let inFlight: Bool
    let canRespond: Bool
    /// The replies, or nil to skip.
    let answer: ([QuestionReply]?) -> Void
    @State private var picked: [[String]] = []
    @State private var other: [String] = []

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Label {
                Text(questions.count == 1 ? "The agent asks" : "The agent asks \(questions.count) questions")
                    .otFont(.body, weight: .semibold)
            } icon: {
                Image(systemName: "questionmark.circle.fill")
            }
            .foregroundStyle(OTTheme.toneActive)
            ForEach(Array(questions.enumerated()), id: \.offset) { index, question in
                questionBlock(index, question)
            }
            OTHStack(spacing: .sm) {
                if inFlight {
                    Text("Sending\u{2026}").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                #if os(iOS)
                skipButton.buttonStyle(.bordered).frame(maxWidth: .infinity)
                answerButton.buttonStyle(.borderedProminent).frame(maxWidth: .infinity)
                #else
                OTSpacer(minLength: .sm)
                skipButton.buttonStyle(.bordered)
                answerButton.buttonStyle(.borderedProminent)
                #endif
            }
        }
        .otPadding(.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(OTTheme.wash, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(OTTheme.outline))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Question from the agent")
        .onAppear {
            if picked.count != questions.count {
                picked = Array(repeating: [], count: questions.count)
                other = Array(repeating: "", count: questions.count)
            }
        }
    }

    @ViewBuilder
    private func questionBlock(_ index: Int, _ question: QuestionView) -> some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            if let header = question.header {
                Text(header).otFont(.caption, weight: .semibold).foregroundStyle(OTTheme.toneActive)
            }
            Text(question.question)
                .otFont(.body, weight: .semibold)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            ForEach(Array(question.options.enumerated()), id: \.offset) { _, option in
                optionRow(index, question.multiSelect, option)
            }
            TextField(
                question.options.isEmpty ? "Your answer" : "Or answer in your own words",
                text: Binding(
                    get: { index < other.count ? other[index] : "" },
                    set: { value in
                        guard index < other.count else { return }
                        other[index] = value
                        // One pick: your own words replace it.
                        if !question.multiSelect && !value.trimmingCharacters(in: .whitespaces).isEmpty {
                            picked[index] = []
                        }
                    }
                )
            )
            .otField()
            .disabled(!canRespond)
            .accessibilityLabel("Answer to: \(question.question)")
        }
    }

    private func optionRow(_ index: Int, _ multi: Bool, _ option: QuestionOptionView) -> some View {
        let on = index < picked.count && picked[index].contains(option.label)
        let icon = multi
            ? (on ? "checkmark.square.fill" : "square")
            : (on ? "largecircle.fill.circle" : "circle")
        return Button {
            guard index < picked.count else { return }
            if multi {
                if let at = picked[index].firstIndex(of: option.label) {
                    picked[index].remove(at: at)
                } else {
                    picked[index].append(option.label)
                }
            } else {
                picked[index] = [option.label]
                other[index] = ""
            }
        } label: {
            Label {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    Text(option.label).otFont(.body)
                    if let description = option.description {
                        Text(description).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
            } icon: {
                Image(systemName: icon).foregroundStyle(on ? OTTheme.toneActive : Tokens.Colors.textMuted)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!canRespond)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    /// One reply per question, or nil while one has no answer.
    private var replies: [QuestionReply]? {
        guard picked.count == questions.count else { return nil }
        var out: [QuestionReply] = []
        for (index, question) in questions.enumerated() {
            var parts = picked[index]
            let own = other[index].trimmingCharacters(in: .whitespacesAndNewlines)
            if !own.isEmpty { parts.append(own) }
            guard !parts.isEmpty else { return nil }
            out.append(QuestionReply(question: question.question, answer: parts.joined(separator: ", ")))
        }
        return out
    }

    private var skipButton: some View {
        Button { answer(nil) } label: {
            Text("Skip")
                #if os(iOS)
                .frame(maxWidth: .infinity, minHeight: 36)
                #endif
        }
        .disabled(!canRespond)
        .help("Continue without an answer")
        #if os(iOS)
        .controlSize(.large)
        #endif
    }

    private var answerButton: some View {
        Button { if let replies { answer(replies) } } label: {
            Text("Answer")
                #if os(iOS)
                .frame(maxWidth: .infinity, minHeight: 36)
                #endif
        }
        .disabled(!canRespond || replies == nil)
        #if os(iOS)
        .controlSize(.large)
        #endif
    }
}

private struct QuestionResolvedRows: View {
    let replies: [QuestionReply]
    let outcome: QuestionOutcome

    var body: some View {
        let (verb, icon): (String, String) = switch outcome {
        case .answered: ("Answered", "checkmark")
        case .declined: ("Skipped", "minus.circle")
        case .cancelled: ("Cancelled", "stop.circle")
        case .interrupted: ("Interrupted", "clock")
        }
        OTVStack(alignment: .leading, spacing: .xs) {
            ForEach(Array(replies.enumerated()), id: \.offset) { _, reply in
                Label {
                    Text("\(verb): \(reply.question)" + (reply.answer.isEmpty ? "" : " \u{2014} \(reply.answer)"))
                        .otFont(.caption)
                } icon: {
                    Image(systemName: icon)
                }
                .foregroundStyle(Tokens.Colors.textMuted)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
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

struct PhaseStrip: View {
    @ByReference var view: ChatView
    let send: (Intent) -> Void
    /// Whether Esc stops the turn. The chat dock sets it false: there Esc collapses the dock.
    var escapeStops = true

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
                .keyboardShortcut(escapeStops ? .cancelAction : nil)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .lg)
        .otMaxWidth(.reading)
        .frame(maxWidth: .infinity)
    }
}

private struct QueueStrip: View {
    @ByReference var view: ChatView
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
                    .otField()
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


// MARK: - Linked issues

/// The issues linked to this chat, as a row of chips above the composer. A chip not yet sent is
/// accented (the next message carries it); a sent one is muted. Tapping opens the issue; the x unlinks.
struct LinkedIssueChips: View {
    let chips: [LinkedIssueChipView]
    let hint: String?
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            ScrollView(.horizontal, showsIndicators: false) {
                OTHStack(spacing: .sm) {
                    ForEach(chips, id: \.self) { chip in
                        LinkedIssueChip(chip: chip, send: send)
                    }
                }
            }
            if let hint {
                Text(hint)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .otPadding(.horizontal, .md)
        .otPadding(.top, .sm)
    }
}

private struct LinkedIssueChip: View {
    let chip: LinkedIssueChipView
    let send: (Intent) -> Void

    private var tint: Color { chip.sent ? Tokens.Colors.textMuted : Tokens.Colors.toneActive }

    var body: some View {
        OTHStack(spacing: .xs) {
            Button {
                send(.openLinkedIssue(repositoryId: chip.repositoryId, key: chip.key))
            } label: {
                OTHStack(spacing: .xs) {
                    Text(chip.displayKey).otFont(.caption, design: .monospaced)
                    Text(chip.title).otFont(.caption).lineLimit(1).truncationMode(.tail)
                        .frame(maxWidth: 220, alignment: .leading)
                }
            }
            .buttonStyle(.plain)
            .help(chip.title)
            Button {
                send(.unlinkChatIssue(repositoryId: chip.repositoryId, key: chip.key))
            } label: {
                Image(systemName: "xmark").font(.caption2)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(chip.removeLabel)
            .help(chip.removeLabel)
        }
        .foregroundStyle(tint)
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .sm)
        .background(tint.opacity(chip.sent ? 0.08 : 0.14), in: Capsule())
    }
}

/// A sent prompt: its text, each `@path` mention drawn as its type icon and filename. The full
/// paths are the tooltip on macOS and listed in the context menu (with Copy Message, which copies
/// the prompt as sent) on both platforms.
private struct PromptBubble: View {
    let prompt: String
    let segments: [PromptSegment]
    let send: (Intent) -> Void

    var body: some View {
        let paths = mentionPaths(segments)
        promptText(segments)
            .otFont(.body)
            .foregroundStyle(Tokens.Colors.text)
            .textSelection(.enabled)
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .md)
            .background(
                OTTheme.selection,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.md)
            )
            #if os(macOS)
            .help(paths.joined(separator: "\n"))
            #endif
            .contextMenu {
                if !paths.isEmpty {
                    ForEach(paths, id: \.self) { path in
                        Button {
                            send(.copyText(text: path, label: "path"))
                        } label: {
                            Label(path, systemImage: fileIcon(path: path).symbol)
                        }
                    }
                    Divider()
                }
                Button("Copy Message") { send(.copyText(text: prompt, label: "message")) }
            }
    }
}
