// One conversation (ADR-24): the toolbar (app-core's `RouteToolbarView`), the repository and linked
// issue strip, the thread of turns, the run-phase strip, the queue strip and the composer. Views are thin over the app-core `ChatView` (ADR-22): they draw what it carries and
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
    /// The composer's field has the keyboard: a number key then types, it does not answer a card.
    @State private var composerFocused = false

    /// The toolbar, with its actions withheld while the phone is offline (the breadcrumb stays).
    private var toolbar: RouteToolbarView {
        var toolbar = view.toolbar
        if readOnly {
            toolbar.secondary = []
            toolbar.more = []
            toolbar.primary = nil
            toolbar.status = nil
        }
        return toolbar
    }

    private let scale = OTScale()

    var body: some View {
        VStack(spacing: 0) {
            if let page = view.newThread {
                // A thread not started is the new thread page, not an empty conversation.
                NewThreadPage(
                    view: view, page: page, send: send, online: online, readOnly: readOnly,
                    composerFocused: $composerFocused
                )
            } else {
                threadContent
            }
        }
        .background(Tokens.Colors.surface)
        // Whenever app-core has the add-repositories sheet open: the strip may be hidden (one
        // repository) and the toolbar's more menu opens it all the same.
        .threadRepositoryPicker(view.threadRepositories, send: send)
        // A link a sandboxed surface asked to open (app-core checked it is http, https or mailto),
        // once per token: one asked for before this screen appeared is not opened again.
        .onAppear { openedLink = view.openLink?.token }
        .onChange(of: view.openLink?.token) { _, token in
            guard let link = view.openLink, token != openedLink, let url = URL(string: link.url) else { return }
            openedLink = token
            openURL(url)
        }
        #if os(iOS)
        .navigationTitle(view.toolbar.breadcrumb?.current ?? view.title)
        #endif
        // Esc closes an open review first (its own handler), so the toolbar's Stop leaves Esc alone.
        .toolbar {
            RouteToolbarContent(toolbar: toolbar, send: send, escapeStops: view.changes.review == nil)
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
                    ChatDrawer(view: drawer, copy: view.copyActions, send: send)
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

    @ViewBuilder private var threadContent: some View {
        if view.stripVisible, !readOnly {
            ThreadStrip(view: view, send: send)
        }
        #if os(macOS)
        if let review = view.changes.review {
            // The open review: the conversation in a column with a compact composer, then the
            // file list and the diff. On a narrow window the conversation and the list give way
            // first, so the diff keeps a readable width.
            GeometryReader { geometry in
                let widths = ReviewWidths(total: geometry.size.width, list: scale(Tokens.Layout.list))
                HStack(spacing: 0) {
                    conversation(compact: true)
                        .frame(width: widths.conversation)
                        .clipped()
                    Divider()
                    ChangesReviewPanes(view: view.changes, review: review, filesWidth: widths.files, send: send)
                        .frame(maxWidth: .infinity)
                }
            }
        } else {
            conversation(compact: false)
        }
        #else
        conversation(compact: false)
        #endif
    }

    /// The thread, the changes bar and what sits under them (strips, prompts, the composer).
    private func conversation(compact: Bool) -> some View {
        VStack(spacing: 0) {
            ChatThread(view: view, send: send, composerFocused: composerFocused)
                // On its own node: the drawer's sheet below sits on the stack, and two sheets on
                // one view fight over presentation.
                .sheet(isPresented: Binding(
                    get: { view.rewind != nil },
                    set: { if !$0 && view.rewind != nil { send(.rewind(input: .cancel)) } }
                )) {
                    if let rewind = view.rewind { RewindSheet(view: rewind, send: send) }
                }
            if !compact { ChangesPanel(view: view.changes, send: send) }
            if readOnly {
                Divider()
                Label("You are offline. Cached threads are read-only.", systemImage: "icloud.slash")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity)
                    .otPadding(.md)
            } else {
                // Stop is on the toolbar; the strip only says what the agent is doing.
                if view.phase != .idle {
                    PhaseStrip(view: view, send: send, showsStop: false)
                }
                if !view.queued.isEmpty {
                    QueueStrip(view: view, send: send)
                }
                WorktreePromptsStrip(prompts: view.worktreePrompts, send: send)
                if let bar = view.archived {
                    Divider()
                    ArchivedBar(bar: bar, chatId: view.chatId, send: send)
                        .reportsToastInset("composer")
                } else {
                    ComposerSlot(
                        composer: view.composer, focusRequest: view.focusComposer,
                        fieldFocus: $composerFocused, compact: compact, send: send
                    )
                    .equatable()
                    .id(view.chatId ?? "new")
                    .reportsToastInset("composer")
                }
            }
        }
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
struct ComposerSlot: View, Equatable {
    let composer: ComposerView
    let focusRequest: UInt64
    /// Mirrors whether the composer's field has focus.
    let fieldFocus: Binding<Bool>
    /// The changes review's narrow column: one row.
    var compact = false
    /// The new thread page's setup strip.
    var setup: [SetupCellView]?
    let send: (Intent) -> Void

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.composer == rhs.composer && lhs.focusRequest == rhs.focusRequest && lhs.compact == rhs.compact
            && lhs.setup == rhs.setup
    }

    var body: some View {
        ChatComposer(
            composer: composer, send: send, focusRequest: focusRequest, fieldFocus: fieldFocus,
            compact: compact, setup: setup)
    }
}

// MARK: - Agent sessions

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
    /// The composer's field has the keyboard (a number key types there, it never answers a card).
    var composerFocused = false
    /// The last number key pressed on the transcript, for the newest waiting card to act on.
    @State private var cardKey: CardKeyPress?
    @State private var cardKeyCount = 0
    @FocusState private var transcriptFocused: Bool
    /// While a group or card was just opened or closed, the thread neither follows the bottom nor
    /// re-anchors to it: the rows the user is looking at stay where they are.
    private var hold: ScrollHold { .shared }

    /// A group is on screen, and nothing waits on an answer: E may fold or open them all.
    private var canToggleAllGroups: Bool {
        var any = false
        for turn in view.turns {
            for item in turn.items {
                switch item {
                case .activity: any = true
                case .permissionPrompt, .questionPrompt, .appAsk: return false
                default: break
                }
            }
        }
        return any
    }

    /// The newest card still waiting on an answer, and the keys it carries (app-core's words).
    private var waitingCard: WaitingCard? { newestWaitingCard(in: view.turns) }

    var body: some View {
        let send = holdingScroll(self.send)
        let waiting = waitingCard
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
                .environment(\.newestCardId, waiting?.id)
                .environment(\.cardKeyPress, cardKey)
            }
            .defaultScrollAnchor(hold.active ? .top : .bottom)
            #if os(macOS)
            // E folds or opens every group, like the other app. A number key presses the newest
            // waiting card's button or option that carries it (app-core words the keys). A focused
            // text field types the letter or digit itself, so neither reaches here. A new card takes
            // the keyboard unless the composer has it; click the transcript to give it the keyboard.
            .focusable()
            .focused($transcriptFocused)
            .focusEffectDisabled()
            .onKeyPress(phases: .down) { press in
                guard press.modifiers.isEmpty else { return .ignored }
                if press.characters == "e", canToggleAllGroups {
                    send(.toggleAllActivityGroups)
                    return .handled
                }
                if let waiting, !composerFocused, waiting.keys.contains(press.characters) {
                    cardKeyCount += 1
                    cardKey = CardKeyPress(id: cardKeyCount, key: press.characters)
                    return .handled
                }
                return .ignored
            }
            .onChange(of: waiting?.id) { _, id in
                if id != nil, !composerFocused { transcriptFocused = true }
            }
            #endif
            // Pinned to the bottom while a reply streams. Only the last turn grows, so it alone is
            // compared (not the whole transcript), and nothing scrolls animated mid-stream: an
            // animation would run frames of its own on top of every push.
            .onChange(of: view.turns.last) { _, _ in
                if view.phase != .idle, !hold.active { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .onChange(of: view.turns.count) { _, _ in
                if view.phase == .idle {
                    withAnimation { proxy.scrollTo("bottom", anchor: .bottom) }
                } else {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
            // `OT_APP_SCRIPT=scroll:top|bottom` (profiling): jump to the first loaded turn or the end.
            .onReceive(NotificationCenter.default.publisher(for: ScriptSteps.scroll)) { note in
                if note.object as? String == "top", let first = view.turns.first {
                    proxy.scrollTo(first.id, anchor: .top)
                } else {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
        }
    }
}

// MARK: - Request cards

/// A number key pressed while the transcript has the keyboard; `id` makes a repeat a new event.
struct CardKeyPress: Equatable {
    let id: Int
    let key: String
}

private struct CardKeyPressKey: EnvironmentKey { static let defaultValue: CardKeyPress? = nil }
private struct NewestCardIdKey: EnvironmentKey { static let defaultValue: String? = nil }

extension EnvironmentValues {
    fileprivate var cardKeyPress: CardKeyPress? {
        get { self[CardKeyPressKey.self] }
        set { self[CardKeyPressKey.self] = newValue }
    }

    /// The id of the card number keys go to: the newest one still waiting on an answer.
    fileprivate var newestCardId: String? {
        get { self[NewestCardIdKey.self] }
        set { self[NewestCardIdKey.self] = newValue }
    }
}

/// The newest card waiting on an answer, and the number keys it carries.
private struct WaitingCard {
    let id: String
    let keys: Set<String>
}

/// How many of the latest turns can hold a card that is still waiting.
private let waitingTurnWindow = 4

private func permissionCardId(_ requestId: String) -> String { "permission:\(requestId)" }
private func appAskCardId(_ callId: String, _ ask: AppAskView) -> String { "app:\(callId):\(ask.askId)" }
private func questionCardId(_ requestId: String) -> String { "question:\(requestId)" }

private func newestWaitingCard(in turns: [TurnView]) -> WaitingCard? {
    for turn in turns.suffix(waitingTurnWindow).reversed() {
        for item in turn.items.reversed() {
            switch item {
            case let .permissionPrompt(requestId, _, _, _, _, _, _, canRespond, card) where canRespond:
                return WaitingCard(
                    id: permissionCardId(requestId),
                    keys: Set([card.allowKey, card.alwaysKey, card.denyKey].filter { !$0.isEmpty })
                )
            case let .appAsk(callId, ask, canRespond) where canRespond:
                let card = appAskCard(action: ask.action, asker: ask.asker)
                return WaitingCard(id: appAskCardId(callId, ask), keys: [card.allowKey, card.denyKey])
            case let .questionPrompt(requestId, questions, _, canRespond, _) where canRespond:
                let keys = questions.flatMap(\.options).compactMap(\.keyHint)
                return WaitingCard(id: questionCardId(requestId), keys: Set(keys))
            default:
                continue
            }
        }
    }
    return nil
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
            MessageFooter(turn: turn, send: send)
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
        case let .activity(group):
            ActivityGroupRow(group: group, send: send)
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
        case let .permissionPrompt(requestId, tool, summary, input, _, _, inFlight, canRespond, card):
            PermissionCard(
                id: permissionCardId(requestId), tool: tool, summary: summary, input: input, card: card,
                inFlight: inFlight, canRespond: canRespond, denyReason: true
            ) { choice, message in
                send(.answerPermission(turnId: turnId, requestId: requestId, choice: choice, message: message))
            }
        case let .appAsk(callId, ask, canRespond):
            PermissionCard(
                id: appAskCardId(callId, ask), tool: ask.action, summary: ask.summary, input: ask.input,
                card: appAskCard(action: ask.action, asker: ask.asker),
                inFlight: false, canRespond: canRespond, denyReason: false
            ) { choice, _ in
                send(.answerAppAsk(callId: callId, askId: ask.askId, choice: choice))
            }
        case let .appAskDecided(decided):
            PermissionResolvedRow(
                tool: decided.action, summary: decided.summary, outcome: decided.outcome, message: nil
            )
        case let .permissionResolved(id, tool, summary, outcome, message, line, open, _):
            ResolvedCardRow(id: id, icon: outcome.mark.icon, line: line, open: open, send: send) {
                Text("\(outcome.mark.verb) \(tool)").otFont(.caption, weight: .semibold)
                CodeBlock(title: nil, text: summary, tone: nil)
                if let message { Text(message).otFont(.body) }
            }
        case let .questionPrompt(requestId, questions, inFlight, canRespond, card):
            QuestionCard(
                id: questionCardId(requestId), card: card, questions: questions, inFlight: inFlight,
                canRespond: canRespond
            ) { answers in
                send(.answerQuestion(turnId: turnId, requestId: requestId, answers: answers))
            }
            .id(requestId)
        case let .questionResolved(id, replies, outcome, line, open):
            ResolvedCardRow(id: id, icon: outcome.icon, line: line, open: open, send: send) {
                ForEach(Array(replies.enumerated()), id: \.offset) { _, reply in
                    OTVStack(alignment: .leading, spacing: .xxs) {
                        Text(reply.question).otFont(.caption, weight: .semibold)
                        if !reply.answer.isEmpty { Text(reply.answer).otFont(.body) }
                    }
                }
            }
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

/// Opens a delegated chat (plan 01a2344c) as its own screen, on the Mac as on the phone.
func openChatIntent(_ chatId: String) -> Intent {
    .openChat(chatId: chatId)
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

/// A tool call the agent is waiting on; there is no allow-always. app-core words the card: its
/// title, how long it has waited, the one line on why, and Allow once / Deny with their number keys
/// (1 and 3), which the transcript presses while no text field has the keyboard (macOS). With
/// `denyReason`, an optional one-line reason field goes to the agent with a deny (blank sends none):
/// Return in it denies, and Esc in it is swallowed so it never stops the chat. No default or cancel
/// shortcut otherwise: Esc is the chat's Stop key and Return sends the composer.
private struct PermissionCard: View {
    let id: String
    let tool: String
    let summary: String
    let input: String
    let card: PermissionCardView
    let inFlight: Bool
    let canRespond: Bool
    let denyReason: Bool
    /// The choice, and the reason to send with a deny (nil when blank or allowing).
    let answer: (PermissionChoice, String?) -> Void
    @State private var expanded = false
    @State private var message = ""
    @Environment(\.newestCardId) private var newestCardId
    @Environment(\.cardKeyPress) private var keyPress

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                Label {
                    Text(card.title).otFont(.body, weight: .semibold)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill")
                }
                .foregroundStyle(Tokens.Colors.toneWarning)
                OTSpacer(minLength: .sm)
                if !card.waitingLabel.isEmpty {
                    Text(card.waitingLabel)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .accessibilityLabel(card.waitingLabel)
                }
            }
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
            if !card.why.isEmpty {
                Text(card.why).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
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
                #if os(iOS)
                // Two full-width, tall buttons on the phone, side by side.
                button(card.denyLabel, key: nil, .deny).buttonStyle(.bordered).frame(maxWidth: .infinity)
                button(card.allowLabel, key: nil, .allow).buttonStyle(.borderedProminent).frame(maxWidth: .infinity)
                #else
                button(card.allowLabel, key: card.allowKey, .allow).buttonStyle(.borderedProminent)
                if !card.alwaysLabel.isEmpty {
                    button(card.alwaysLabel, key: card.alwaysKey, .alwaysAllow).buttonStyle(.bordered)
                }
                button(card.denyLabel, key: card.denyKey, .deny).buttonStyle(.bordered)
                OTSpacer(minLength: .sm)
                if inFlight {
                    Text("Sending\u{2026}").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                #endif
            }
            #if os(iOS)
            if !card.alwaysLabel.isEmpty {
                button(card.alwaysLabel, key: nil, .alwaysAllow).buttonStyle(.bordered).frame(maxWidth: .infinity)
            }
            if inFlight {
                Text("Sending\u{2026}").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            #endif
        }
        .otPadding(.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.wash), in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.outline)))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Permission request for \(tool)")
        .onChange(of: keyPress) { _, press in
            guard let press, canRespond, newestCardId == id else { return }
            if press.key == card.allowKey {
                respond(.allow)
            } else if !card.alwaysKey.isEmpty, press.key == card.alwaysKey {
                respond(.alwaysAllow)
            } else if press.key == card.denyKey {
                respond(.deny)
            }
        }
    }

    private func respond(_ choice: PermissionChoice) {
        let text = message.trimmingCharacters(in: .whitespacesAndNewlines)
        answer(choice, choice == .deny && !text.isEmpty ? text : nil)
    }

    private func button(_ title: String, key: String?, _ choice: PermissionChoice) -> some View {
        Button { respond(choice) } label: {
            OTHStack(spacing: .xs) {
                Text(title)
                if let key { Keycap(text: key) }
            }
            #if os(iOS)
            .frame(maxWidth: .infinity, minHeight: 36)
            #endif
        }
        .disabled(!canRespond)
        .accessibilityHint(key.map { "Key \($0)" } ?? "")
        #if os(iOS)
        .controlSize(.large)
        #endif
    }
}

/// A clarifying question the agent is waiting on, under any access mode. Each question offers its
/// options as rows (one pick, or several for a multi-select question) and a field for the user's own
/// words; Answer is enabled once every question has an answer, and Skip tells the agent no answer
/// came. app-core words the card (title, waiting time, key hint) and numbers the options 1 to 9
/// across the questions; the number key picks (or, on a multi-select question, toggles) its option
/// while no text field has the keyboard (macOS). Esc stops the chat and Return sends the composer,
/// so neither answers the card.
private struct QuestionCard: View {
    let id: String
    let card: QuestionCardView
    let questions: [QuestionView]
    let inFlight: Bool
    let canRespond: Bool
    /// The replies, or nil to skip.
    let answer: ([QuestionReply]?) -> Void
    @State private var picked: [[String]] = []
    @State private var other: [String] = []
    @Environment(\.newestCardId) private var newestCardId
    @Environment(\.cardKeyPress) private var keyPress

    private var numbered: Bool {
        questions.contains { $0.options.contains { $0.keyHint != nil } }
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .sm) {
                Label {
                    Text(card.title).otFont(.body, weight: .semibold)
                } icon: {
                    Image(systemName: "questionmark.circle.fill")
                }
                .foregroundStyle(OTTheme.toneActive)
                OTSpacer(minLength: .sm)
                if !card.waitingLabel.isEmpty {
                    Text(card.waitingLabel)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            ForEach(Array(questions.enumerated()), id: \.offset) { index, question in
                questionBlock(index, question)
            }
            OTHStack(spacing: .sm) {
                #if os(iOS)
                skipButton.buttonStyle(.bordered).frame(maxWidth: .infinity)
                answerButton.buttonStyle(.borderedProminent).frame(maxWidth: .infinity)
                #else
                if numbered {
                    Text(card.keyHint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTSpacer(minLength: .sm)
                if inFlight {
                    Text("Sending\u{2026}").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                skipButton.buttonStyle(.bordered)
                answerButton.buttonStyle(.borderedProminent)
                #endif
            }
            #if os(iOS)
            if inFlight {
                Text("Sending\u{2026}").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            #endif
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
        .onChange(of: keyPress) { _, press in
            guard let press, canRespond, newestCardId == id else { return }
            for (index, question) in questions.enumerated() {
                if let option = question.options.first(where: { $0.keyHint == press.key }) {
                    pick(index, question.multiSelect, option)
                    return
                }
            }
        }
    }

    /// Picks `option` of question `index`; on a multi-select question it toggles instead.
    private func pick(_ index: Int, _ multi: Bool, _ option: QuestionOptionView) {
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
            pick(index, multi, option)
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
            #if os(macOS)
            .overlay(alignment: .trailing) {
                if let key = option.keyHint { Keycap(text: key).accessibilityLabel("Key \(key)") }
            }
            #endif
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

private struct PermissionResolvedRow: View {
    let tool: String
    let summary: String
    let outcome: PermissionOutcome
    let message: String?

    var body: some View {
        let (verb, icon) = outcome.mark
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

struct CodeBlock: View {
    let title: String?
    let text: String
    let tone: Tone?

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            if let title {
                Text(title).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            }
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
    /// Whether the strip draws Stop. A thread's Stop is on its toolbar; the plan dock draws its own.
    var showsStop = true

    var body: some View {
        OTHStack(spacing: .sm) {
            if let group = liveActivityGroup(view), let live = group.live {
                LiveActivityLine(group: group, live: live, send: holdingScroll(send))
            } else if view.phase != .idle {
                ProgressView().controlSize(.small)
                Text(view.phaseLabel).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            Spacer()
            if showsStop {
                Button { send(.stopChat) } label: { Label("Stop", systemImage: "stop.fill") }
                    .disabled(!view.canStop)
                    .help(view.stopDisabledReason ?? "Stop the running turn (Esc)")
                    .keyboardShortcut(escapeStops ? .cancelAction : nil)
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .lg)
        .otMaxWidth(.reading)
        .frame(maxWidth: .infinity)
    }
}

/// The Queued block above the composer: app-core's heading (title, count and when they send), a
/// numbered row for each message with Edit, Remove and Send now, and a note when they are paused.
private struct QueueStrip: View {
    @ByReference var view: ChatView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            if let header = view.queueHeader {
                OTHStack(spacing: .sm) {
                    Text(header.title).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    Text("\(header.count) \u{b7} \(header.summary)")
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                .accessibilityElement(children: .combine)
            }
            ForEach(view.queued, id: \.id) { QueuedRow(turn: $0, send: send) }
            if let note = view.queueNote {
                Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Queued messages")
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
            Text("\(turn.number)")
                .otFont(.caption, weight: .semibold, design: .monospaced)
                .foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityHidden(true)
            if editing {
                TextField("Queued message", text: $draft, axis: .vertical)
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
                    .help(turn.prompt)
                Button(turn.editLabel) { draft = turn.prompt; editing = true }
                    .disabled(!turn.canEdit)
                Button(turn.removeLabel) { send(.removeQueuedTurn(turnId: turn.id)) }
                    .disabled(!turn.canRemove)
                Button(turn.sendNowLabel) { send(.sendQueuedTurnNow(turnId: turn.id)) }
                    .disabled(!turn.canSendNow)
                    .help(turn.disabledReason ?? turn.sendNowHint)
            }
        }
        .buttonStyle(.borderless)
        .otFont(.caption)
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

/// The strip under the toolbar: a chip for each repository and its branch, Add a repository, and
/// the linked issues. app-core says when it shows (`stripVisible`).
private struct ThreadStrip: View {
    let view: ChatView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            ThreadRepositoriesBar(view: view.threadRepositories, send: send)
            if !view.linkedIssues.isEmpty {
                LinkedIssueChips(chips: view.linkedIssues, hint: view.linkedIssuesHint, send: send)
            }
        }
        .otPadding(.bottom, .sm)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Repositories and linked issues")
        Divider()
    }
}

/// The issues linked to this chat, as a row of chips in the strip under the toolbar. A chip not yet sent is
/// accented (the next message carries it); a sent one is muted. Tapping opens the issue; the x unlinks.
struct LinkedIssueChips: View {
    let chips: [LinkedIssueChipView]
    let hint: String?
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            ScrollView(.horizontal, showsIndicators: false) {
                OTHStack(spacing: .sm) {
                    Text("Linked")
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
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

#if os(macOS)
/// The open review's column widths in `total`: the conversation (1.5 lists) and the file list (one)
/// give way first, so the diff keeps at least 1.2 lists, and neither goes below its floor.
struct ReviewWidths {
    let conversation: CGFloat
    let files: CGFloat

    init(total: CGFloat, list: CGFloat) {
        let excess = max(0, list * 3.7 - total)
        conversation = max(list * 0.75, list * 1.5 - excess * 0.6)
        files = max(list * 0.6, list - excess * 0.4)
    }
}
#endif
