// The chat composer: a growing text field, a toolbar of system menus (model, effort, access) and a
// popover for the targets, the full-access warning, a "Remember" toggle, the dictation mic and the
// send button. Return sends and Shift+Return adds a newline on the Mac; Shift+Command+M dictates.
// Everything the controls offer, and whether they are enabled, comes from `ComposerView`.

import SwiftUI

/// How the plan and task screens' chat dock (OT plan 43854e09) draws the composer.
enum DockComposerStyle {
    /// The collapsed dock's one row: the text field and Send, nothing else.
    case row
    /// The expanded dock: the full composer, sending with `Intent.sendDockChat`.
    case full
}

struct ChatComposer: View {
    let composer: ComposerView
    let send: (Intent) -> Void
    /// The view's `focusComposer`: the field takes focus whenever it appears or changes while not
    /// 0 (a new thread was asked for).
    var focusRequest: UInt64 = 0
    /// Set when the composer sits in the chat dock: Return and Send then send `.sendDockChat`
    /// (which also expands a collapsed dock) instead of `.sendChat`.
    var dock: DockComposerStyle?
    /// Mirrors whether the text field has focus, so a screen can stand its ← / → / Esc shortcuts down.
    var fieldFocus: Binding<Bool>?

    /// The text being typed. The model's draft only feeds it when it is cleared (after a send) or
    /// restored into an empty field, so a late echo of the draft never overwrites fresh typing.
    @State private var text: String
    @State private var showTargets = false
    @FocusState private var focused: Bool
    /// The caret's UTF-16 offset in the live field; nil until it reports one (the plain field has no
    /// selection API on the deployment target, so app-core's caret-at-end default holds there).
    @State private var caret: UInt32?
    @State private var caretRequest: CaretRequest?
    @State private var caretRequests: UInt64 = 0
    /// Set when a menu pick was sent: the next model draft that differs from the field is taken.
    @State private var picking = false

    init(
        composer: ComposerView, send: @escaping (Intent) -> Void, focusRequest: UInt64 = 0,
        dock: DockComposerStyle? = nil, fieldFocus: Binding<Bool>? = nil
    ) {
        self.composer = composer
        self.send = send
        self.focusRequest = focusRequest
        self.dock = dock
        self.fieldFocus = fieldFocus
        _text = State(initialValue: composer.draft)
    }

    var body: some View {
        if dock == .row { rowBody } else { fullBody }
    }

    /// The collapsed dock: the field fills the row and Send follows it.
    private var rowBody: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            if let error = composer.setupError ?? composer.error {
                Label(error, systemImage: "exclamationmark.circle.fill")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.toneDanger)
                    .lineLimit(1)
            }
            OTHStack(spacing: .sm) {
                plainField
                Button(action: submit) {
                    Label(composer.sendLabel, systemImage: composer.willQueue ? "text.append" : "arrow.up")
                        .labelStyle(.iconOnly)
                        .otFont(.body, weight: .medium)
                }
                .buttonStyle(.borderedProminent)
                .tint(Tokens.Colors.toneActive)
                .disabled(!composer.canSend)
                .help(composer.sendDisabledReason ?? composer.sendLabel)
            }
        }
        .onChange(of: composer.draft) { _, draft in syncDraft(draft) }
        .onChange(of: focused) { _, now in fieldFocus?.wrappedValue = now }
        .onDisappear { fieldFocus?.wrappedValue = false }
    }

    private var fullBody: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            if let error = composer.setupError ?? composer.error {
                Label(error, systemImage: "exclamationmark.circle.fill")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.toneDanger)
            }
            DictationStrip(dictation: composer.dictation, send: send)
            if !composer.slashCommands.isEmpty { slashMenu }
            if mentionsShown { mentionMenu }
            field
            toolbar
            if let warning = composer.driverWarning {
                Label(warning, systemImage: "exclamationmark.triangle.fill")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.toneDanger)
            }
            if let warning = composer.warning {
                Label(warning, systemImage: "exclamationmark.triangle.fill")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.toneWarning)
            }
        }
        .otPadding(.md)
        .otMaxWidth(.reading)
        .frame(maxWidth: .infinity)
        .onChange(of: composer.draft) { _, draft in syncDraft(draft) }
        // A finished dictation appends to the model's draft: take it, even over typed text (the
        // draft already holds that typing).
        .onChange(of: composer.dictation.phase) { old, new in
            if old != .idle, new == .idle { text = composer.draft }
        }
        .onChange(of: focused) { _, now in fieldFocus?.wrappedValue = now }
        .onChange(of: liveFocused) { _, now in fieldFocus?.wrappedValue = now }
        .onDisappear { fieldFocus?.wrappedValue = false }
    }

    @State private var liveFocused = false

    @ViewBuilder
    private var field: some View {
        if composer.liveMarkdown {
            LiveMarkdownField(
                text: $text, placeholder: "Message \(composer.driverName)", chatRefs: composer.chatRefs,
                enabled: composer.canEdit, focusRequest: focusRequest, focused: $liveFocused,
                submit: submit, mentionKey: mentionsOpen ? sendMentionKey : nil,
                caretRequest: caretRequest, onCaret: caretMoved,
                canLinkIssues: composer.canLinkPastedIssues,
                linkIssue: { send(.linkPastedIssue(url: $0)) }
            )
            .otPadding(.md)
            .otFieldSurface(focused: liveFocused, radius: Tokens.Radius.md)
            .onChange(of: text) { _, new in draftChanged(new) }
        } else {
            plainField
        }
    }

    private var plainField: some View {
        TextField("Message \(composer.driverName)", text: $text, axis: .vertical)
            .otFont(.body)
            .textFieldStyle(.plain)
            .lineLimit(1...8)
            .focused($focused)
            .task(id: focusRequest) { if focusRequest != 0 { focused = true } }
            .disabled(!composer.canEdit)
            .otPadding(.md)
            .otFieldSurface(focused: focused, radius: Tokens.Radius.md)
            .onChange(of: text) { _, new in draftChanged(new) }
            // While the `@` menu is open it takes these keys, and Return must not send.
            .onKeyPress(.upArrow, phases: .down) { _ in mentionKeyPress(.up) }
            .onKeyPress(.downArrow, phases: .down) { _ in mentionKeyPress(.down) }
            .onKeyPress(.tab, phases: .down) { _ in mentionKeyPress(.accept) }
            .onKeyPress(.escape, phases: .down) { _ in mentionKeyPress(.dismiss) }
            #if os(macOS)
            .onKeyPress(.return, phases: .down) { press in
                if mentionsOpen, mentionKeyPress(.accept) == .handled { return .handled }
                guard !press.modifiers.contains(.shift) else { return .ignored }
                submit()
                return .handled
            }
            #else
            .onKeyPress(.return, phases: .down) { _ in mentionKeyPress(.accept) }
            #endif
    }

    // MARK: The `@` menu

    /// The menu has rows to pick from (and the full composer, which draws it, is showing).
    private var mentionsOpen: Bool { dock != .row && !composer.fileMentions.isEmpty }
    private var mentionsShown: Bool {
        dock != .row && (!composer.fileMentions.isEmpty || composer.mentionIndexing)
    }

    private func sendMentionKey(_ key: MentionKey) {
        if key == .accept { picking = true }
        send(.mentionKey(key: key))
    }

    private func mentionKeyPress(_ key: MentionKey) -> KeyPress.Result {
        guard mentionsOpen else { return .ignored }
        // The rows are the last render's: once the caret has left the `@word`, Return and Tab
        // keep their normal action.
        if key == .accept, !caretInMentionWord(text, caret: Int(caret ?? UInt32.max)) { return .ignored }
        sendMentionKey(key)
        return .handled
    }

    /// The field's text changed: tell app-core. It moves its caret with the edit and the field
    /// reports the real one right after (resending the old one here would put it a key behind).
    private func draftChanged(_ new: String) {
        send(.setChatDraft(text: new))
    }

    private func caretMoved(_ position: UInt32) {
        guard caret != position else { return }
        caret = position
        send(.setChatCaret(position: position))
    }

    /// The model's draft changed. It feeds the field when cleared or restored into an empty field,
    /// or when a menu pick rewrote it (with the caret the pick names).
    private func syncDraft(_ draft: String) {
        if picking, draft != text {
            picking = false
            caret = composer.draftCaret
            caretRequests += 1
            caretRequest = CaretRequest(id: caretRequests, offset: Int(composer.draftCaret))
            text = draft
        } else if draft.isEmpty || text.isEmpty {
            text = draft
        }
    }

    /// The `@` menu: the files and folders the draft's `@word` matches, or an indexing hint.
    private var mentionMenu: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            ScrollViewReader { proxy in
                ScrollView {
                    OTVStack(alignment: .leading, spacing: .xxs) {
                        ForEach(Array(composer.fileMentions.enumerated()), id: \.offset) { index, mention in
                            mentionRow(index, mention)
                        }
                    }
                }
                .frame(maxHeight: 240)
                .fixedSize(horizontal: false, vertical: true)
                .onChange(of: composer.fileMentions.firstIndex(where: \.selected)) { _, index in
                    if let index { proxy.scrollTo(index) }
                }
            }
            if composer.mentionIndexing {
                Text("Indexing files…")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .otPadding(.horizontal, .sm)
            }
        }
        .otPadding(.sm)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
        .accessibilityLabel("Files")
    }

    private func mentionRow(_ index: Int, _ mention: FileMentionView) -> some View {
        Button {
            picking = true
            send(.pickMention(index: UInt32(index)))
        } label: {
            OTHStack(spacing: .sm) {
                Image(systemName: mention.kind == .dir ? "folder" : "doc")
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityHidden(true)
                Text(highlighted(mention.label, mention.highlights, base: Tokens.Colors.text))
                    .otFont(.mono)
                    .lineLimit(1)
                    .truncationMode(.middle)
                if !mention.detail.isEmpty {
                    Text(mention.detail)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                }
                OTSpacer(minLength: .sm)
            }
            .otPadding(.vertical, .xs)
            .otPadding(.horizontal, .sm)
            .background(
                mention.selected ? OTTheme.toneActive.opacity(0.12) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .id(index)
        .accessibilityAddTraits(mention.selected ? .isSelected : [])
    }

    /// The `/` menu: session commands matching the draft. Picking one runs it.
    private var slashMenu: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            ForEach(composer.slashCommands, id: \.name) { command in
                Button {
                    send(.runSessionCommand(command: command.command))
                    text = ""
                } label: {
                    OTHStack(spacing: .sm) {
                        Text(command.name)
                            .otFont(.mono, weight: .medium)
                            .foregroundStyle(Tokens.Colors.text)
                        Text(command.description)
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
                        OTSpacer(minLength: .sm)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .otPadding(.sm)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
    }

    private func submit() {
        guard composer.canSend else { return }
        send(dock == nil ? .sendChat : .sendDockChat)
        text = ""
    }

    /// On the Mac one row holds everything. A phone has no room for that, so the settings scroll
    /// sideways on their own row and Send, which must always be in reach, gets the row below.
    private var toolbar: some View {
        #if os(iOS)
        stackedToolbar
        #else
        // One row when it fits; in a narrow column (the dock beside an inspector) the settings
        // scroll sideways on their own row and Send keeps the row below, as on a phone.
        ViewThatFits(in: .horizontal) {
            OTHStack(spacing: .sm) {
                settings
                OTSpacer(minLength: .sm)
                actions
            }
            .fixedSize(horizontal: true, vertical: false)
            stackedToolbar
        }
        // A borderless-button menu is an AppKit pop-up that draws its label in the fixed system
        // font, so it ignored the user's text size while the targets button and Send followed it.
        // A button-style menu draws the SwiftUI label, so every control here uses the `.body` token.
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize(horizontal: false, vertical: true)
        #endif
    }

    private var stackedToolbar: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            ScrollView(.horizontal, showsIndicators: false) {
                OTHStack(spacing: .md) { settings }
            }
            .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            OTHStack(spacing: .sm) {
                OTSpacer(minLength: .sm)
                actions
            }
        }
        .fixedSize(horizontal: false, vertical: true)
    }

    /// What the next turn runs with: agent, model, effort, access and where it works.
    @ViewBuilder
    private var settings: some View {
        driverMenu
        ChoiceMenu(
            icon: "cpu", title: "Model", choices: composer.models,
            select: { send(.setChatModel(model: $0)) }
        )
        ChoiceMenu(
            icon: "gauge.with.dots.needle.50percent", title: "Effort", choices: composer.efforts,
            select: { send(.setChatEffort(effort: $0)) }
        )
        accessMenu
        targetsButton
    }

    /// Remember, dictation and Send.
    @ViewBuilder
    private var actions: some View {
        if composer.canRememberAccess {
            Toggle("Remember", isOn: Binding(
                get: { composer.rememberAccess },
                set: { send(.setChatRemember(remember: $0)) }
            ))
            .otFont(.caption)
            .fixedSize()
            .help("Keep this access level for new threads")
        }
        DictationButton(dictation: composer.dictation, send: send)
        Button(action: submit) {
            Label(composer.sendLabel, systemImage: composer.willQueue ? "text.append" : "arrow.up")
                .otFont(.body, weight: .medium)
        }
        .buttonStyle(.borderedProminent)
        .tint(OTTheme.toneActive)
        .disabled(!composer.canSend)
        .help(composer.sendDisabledReason ?? composer.sendLabel)
    }

    /// The agent driver: a menu on a new chat, a fixed label once the chat has started. A driver
    /// that cannot run is disabled and its fix is listed under the choices.
    @ViewBuilder
    private var driverMenu: some View {
        if composer.canPickDriver {
            Menu {
                ForEach(composer.drivers, id: \.id) { driver in
                    Button {
                        send(.setChatDriver(driver: driver.id))
                    } label: {
                        if driver.selected {
                            Label(driver.name, systemImage: "checkmark")
                        } else {
                            Text(driver.name)
                        }
                    }
                    .disabled(!driver.canSelect)
                }
                if composer.drivers.contains(where: { $0.disabledReason != nil }) {
                    Divider()
                    ForEach(composer.drivers.filter { $0.disabledReason != nil }, id: \.id) { driver in
                        Text(driver.disabledReason ?? "")
                    }
                }
            } label: {
                MenuLabel(composer.driverName, icon: "sparkles")
                    .foregroundStyle(composer.driverWarning == nil ? Tokens.Colors.text : Tokens.Colors.toneDanger)
            }
            .help("Agent")
        } else {
            Label(composer.driverName, systemImage: "sparkles")
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
                .help(composer.driverDisabledReason ?? "Agent")
        }
    }

    private var accessMenu: some View {
        let current = composer.accessModes.first(where: \.selected)
        return Menu {
            Picker("Access", selection: Binding(
                get: { current?.access ?? .supervised },
                set: { send(.setChatAccess(access: $0)) }
            )) {
                ForEach(composer.accessModes, id: \.access) { mode in
                    Text(mode.label).tag(mode.access)
                }
            }
            .pickerStyle(.inline)
            Divider()
            ForEach(composer.accessModes, id: \.access) { mode in
                Text("\(mode.label): \(mode.description)")
            }
        } label: {
            MenuLabel(
                current?.label ?? "Access",
                icon: current?.elevated == true ? "exclamationmark.shield" : "lock.shield"
            )
            .foregroundStyle(current?.elevated == true ? Tokens.Colors.toneWarning : Tokens.Colors.text)
        }
        .help(current?.description ?? "Access")
        .disabled(!composer.canEdit)
    }

    private var targetsButton: some View {
        let title = composer.targetSummary
        let missing = composer.targetRequired
            && !composer.targetGroups.contains { $0.selectedCount > 0 }
        return Button { showTargets.toggle() } label: {
            MenuLabel(title, icon: "folder", chevron: "chevron.up.chevron.down", truncates: true)
            .foregroundStyle(missing ? Tokens.Colors.toneWarning : Tokens.Colors.text)
        }
        .buttonStyle(.plain)
        .disabled(!composer.canEdit)
        .help("Where the agent works")
        .popover(isPresented: $showTargets, arrowEdge: .top) {
            TargetsPopover(composer: composer, send: send, close: { showTargets = false })
        }
    }
}

/// A composer control's label: icon, title and a chevron, all in the `.body` token so they follow
/// the user's text size together (the targets button and every menu share it).
private struct MenuLabel: View {
    let title: String
    let icon: String
    var chevron = "chevron.down"
    /// Only the targets summary gives way when the bar is short of room; a menu's choice keeps
    /// its full width, as the system pop-up it replaced did.
    var truncates = false

    init(_ title: String, icon: String, chevron: String = "chevron.down", truncates: Bool = false) {
        self.title = title
        self.icon = icon
        self.chevron = chevron
        self.truncates = truncates
    }

    var body: some View {
        OTHStack(spacing: .xs) {
            Label(title, systemImage: icon)
                .lineLimit(1)
                .fixedSize(horizontal: !truncates, vertical: false)
            Image(systemName: chevron)
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityHidden(true)
        }
        .otFont(.body)
    }
}

/// A menu of single-choice options with the system's check mark on the selected one.
private struct ChoiceMenu: View {
    let icon: String
    let title: String
    let choices: [ChoiceView]
    let select: (String) -> Void

    var body: some View {
        let current = choices.first(where: \.selected)
        Menu {
            Picker(title, selection: Binding(get: { current?.id ?? "" }, set: select)) {
                ForEach(choices, id: \.id) { Text($0.label).tag($0.id) }
            }
            .pickerStyle(.inline)
        } label: {
            MenuLabel(current?.label ?? title, icon: icon)
                .foregroundStyle(Tokens.Colors.text)
        }
        .help(title)
    }
}

/// The target picker: a search box over collapsible repository groups of checkouts. Up/down move a
/// highlight over the visible rows, space toggles it (while the search box is empty), typing goes to
/// the search box and Esc closes the popover.
private struct TargetsPopover: View {
    let composer: ComposerView
    let send: (Intent) -> Void
    let close: () -> Void

    @State private var filter: String
    @State private var highlighted: String?
    @FocusState private var searchFocused: Bool

    init(composer: ComposerView, send: @escaping (Intent) -> Void, close: @escaping () -> Void) {
        self.composer = composer
        self.send = send
        self.close = close
        _filter = State(initialValue: composer.targetFilter)
    }

    private var visibleRows: [TargetChoiceView] {
        composer.targetGroups.filter(\.expanded).flatMap(\.choices)
    }

    private var selectedCount: Int {
        composer.targetGroups.reduce(0) { $0 + Int($1.selectedCount) }
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text("Targets").otFont(.headline)
            Text("Up to \(composer.maxTargets). The first is where the agent starts.")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            searchField
            ScrollViewReader { proxy in
                ScrollView {
                    OTLazyVStack(alignment: .leading, spacing: .xs) {
                        ForEach(composer.targetGroups, id: \.repositoryId) { group in
                            groupHeader(group)
                            if group.expanded {
                                ForEach(group.choices, id: \.id) { row($0) }
                            }
                        }
                        if composer.targetGroups.isEmpty {
                            Text("No matching folders")
                                .otFont(.caption)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .otPadding(.sm)
                        }
                    }
                }
                .onChange(of: highlighted) { _, id in
                    if let id { proxy.scrollTo(id) }
                }
            }
            .frame(maxHeight: 360)
        }
        .otPadding(.md)
        .frame(width: 400)
        .onAppear { searchFocused = true }
        .onChange(of: composer.targetFilter) { _, new in
            if new != filter { filter = new }
        }
        .onKeyPress(.downArrow) { move(1); return .handled }
        .onKeyPress(.upArrow) { move(-1); return .handled }
        .onKeyPress(.space) {
            guard filter.isEmpty, let row = visibleRows.first(where: { $0.id == highlighted }) else {
                return .ignored
            }
            if row.canToggle || row.selected { send(.toggleChatTarget(checkoutId: row.id)) }
            return .handled
        }
        .onKeyPress(.escape) { close(); return .handled }
    }

    private var searchField: some View {
        OTHStack(spacing: .sm) {
            Image(systemName: "magnifyingglass").foregroundStyle(Tokens.Colors.textMuted)
            TextField("Search folders", text: $filter)
                .textFieldStyle(.plain)
                .otFont(.body)
                .focused($searchFocused)
                .onChange(of: filter) { _, new in send(.setChatTargetFilter(text: new)) }
            if !filter.isEmpty {
                Button { filter = "" } label: { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.sm)
        .otFieldSurface(focused: searchFocused, radius: Tokens.Radius.md)
    }

    private func move(_ delta: Int) {
        let rows = visibleRows
        guard !rows.isEmpty else { return }
        guard let at = rows.firstIndex(where: { $0.id == highlighted }) else {
            highlighted = (delta > 0 ? rows.first : rows.last)?.id
            return
        }
        highlighted = rows[min(max(at + delta, 0), rows.count - 1)].id
    }

    private func groupHeader(_ group: TargetGroupView) -> some View {
        Button { send(.toggleChatTargetGroup(repositoryId: group.repositoryId)) } label: {
            OTHStack(spacing: .sm) {
                Image(systemName: group.expanded ? "chevron.down" : "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                    .frame(width: 10)
                    .foregroundStyle(Tokens.Colors.textMuted)
                Text(group.name).otFont(.body, weight: .semibold)
                if let remote = group.remoteLabel {
                    Text(remote)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                OTSpacer(minLength: .sm)
                Text("\(group.selectedCount)/\(group.choices.count)")
                    .otFont(.caption)
                    .foregroundStyle(group.selectedCount > 0 ? OTTheme.toneActive : Tokens.Colors.textMuted)
            }
            .otPadding(.vertical, .xs)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func row(_ target: TargetChoiceView) -> some View {
        OTHStack(alignment: .top, spacing: .sm) {
            Toggle(isOn: Binding(
                get: { target.selected },
                set: { _ in send(.toggleChatTarget(checkoutId: target.id)) }
            )) {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    OTHStack(spacing: .sm) {
                        Text(target.label).otFont(.body).lineLimit(1)
                        if let branch = target.branch {
                            SoftPill(text: branch, tone: .neutral)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        if target.position == 1 {
                            SoftPill(text: "Starts here", tone: .active)
                        }
                    }
                    Text(target.pathLabel)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    if !target.canToggle, !target.selected, let reason = target.disabledReason {
                        Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                    }
                }
            }
            .disabled(!target.canToggle && !target.selected)
            OTSpacer(minLength: .sm)
            if target.selected, let position = target.position, position > 1 {
                Button("Make first") { send(.setChatPrimaryTarget(checkoutId: target.id)) }
                    .buttonStyle(.borderless)
                    .otFont(.caption)
            }
        }
        .otPadding(.vertical, points: 3)
        .otPadding(.horizontal, .sm)
        .background(
            highlighted == target.id ? OTTheme.toneActive.opacity(0.12) : .clear,
            in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
        )
        .help(target.path)
        .id(target.id)
    }
}
