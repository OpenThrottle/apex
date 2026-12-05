// The Issues tab (OT plan 01a2344c): one repository's issues from the tracker it is bound to, with
// an issue's detail, its comments and the tracker's transitions, and a "New issue" sheet. It decides
// nothing: every label, enabled state and reason comes from `IssuesView`, and each control sends an
// `IssuesInput`. A wide layout draws the list beside the detail; a narrow one draws the detail alone
// once an issue is open (the shell's Back closes it).

import SwiftUI

struct IssuesScreen: View {
    let view: IssuesView
    let send: (Intent) -> Void
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    private let scale = OTScale()

    private func input(_ input: IssuesInput) { send(.issues(input: input)) }

    private var wide: Bool {
        #if os(macOS)
        true
        #else
        sizeClass == .regular
        #endif
    }

    var body: some View {
        content
            .sheet(isPresented: Binding(
                get: { view.newIssue != nil },
                set: { if !$0 && view.newIssue != nil { input(.cancelNewIssue) } }
            )) {
                if let sheet = view.newIssue {
                    NewIssueSheet(view: sheet, picker: view.picker, send: input)
                        #if os(macOS)
                        .frame(width: scale(480))
                        #endif
                }
            }
    }

    @ViewBuilder private var content: some View {
        if wide {
            HStack(spacing: 0) {
                IssueListColumn(view: view, send: send)
                    .frame(width: scale(.list) * 1.25)
                Divider().overlay(Tokens.Colors.border)
                if let detail = view.detail {
                    IssueDetailPane(detail: detail, picker: view.picker, send: input, intent: send)
                        .id(detail.key)
                } else {
                    Image(systemName: "exclamationmark.circle")
                        .font(.system(size: 32))
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        } else if let detail = view.detail {
            IssueDetailPane(detail: detail, picker: view.picker, send: input, intent: send)
                .id(detail.key)
        } else {
            IssueListColumn(view: view, send: send)
        }
    }
}

// MARK: - List

/// The filters, the banners and the rows of one repository's issues.
private struct IssueListColumn: View {
    let view: IssuesView
    let send: (Intent) -> Void

    private func input(_ input: IssuesInput) { send(.issues(input: input)) }

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .md) {
                filters
                if let unavailable = view.unavailable {
                    OTVStack(alignment: .leading, spacing: .sm) {
                        Banner(text: unavailable.message, tone: .warning)
                        Button(unavailable.actionLabel) { input(unavailable.action) }
                            .buttonStyle(.bordered)
                    }
                }
                if let error = view.error { Banner(text: error, tone: .danger) }
                if view.loading && view.rows.isEmpty {
                    ProgressView().frame(maxWidth: .infinity)
                }
                if let message = view.emptyMessage, view.rows.isEmpty, view.unavailable == nil {
                    EmptyState(icon: "exclamationmark.circle", text: message)
                }
                if !view.rows.isEmpty { rows }
            }
            .otPadding(.lg)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(Tokens.Colors.surface)
    }

    // MARK: Filters

    private var filters: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                Text(view.repositoryLabel).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                repositoryMenu
                if view.loading { ProgressView().controlSize(.small) }
                OTSpacer(minLength: .sm)
            }
            if let tracker = view.trackerLabel {
                Text(tracker).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Picker(
                view.title,
                selection: Binding(
                    get: { view.stateChoices.first { $0.selected }?.state ?? .open },
                    set: { input(.setState(state: $0)) })
            ) {
                ForEach(view.stateChoices, id: \.state) { Text($0.label).tag($0.state) }
            }
            .labelsHidden().pickerStyle(.segmented)
            OTHStack(spacing: .sm) {
                Picker(
                    "Assignee",
                    selection: Binding(
                        get: { view.assigneeChoices.first { $0.selected }?.mode ?? .anyone },
                        set: { input(.setAssigneeMode(mode: $0)) })
                ) {
                    ForEach(view.assigneeChoices, id: \.mode) { Text($0.label).tag($0.mode) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
                if let control = view.assigneeControl {
                    IssuePickerButton(control: control, picker: view.picker, send: input) {
                        if let user = view.assigneeFilter {
                            PickerAvatar(url: user.avatarUrl, name: user.login)
                            Text(user.login).otFont(.body)
                        } else {
                            Text(control.label).otFont(.body)
                        }
                    }
                }
                if let control = view.labelControl {
                    IssuePickerButton(control: control, picker: view.picker, send: input) {
                        if view.labelFilter.isEmpty {
                            Text(control.label).otFont(.body)
                        } else {
                            LabelChips(labels: view.labelFilter)
                        }
                    }
                }
            }
            CommitField(placeholder: view.queryPlaceholder, value: view.query) {
                input(.queryCommitted(text: $0))
            }
            OTHStack(alignment: .top, spacing: .sm) {
                Button(view.clearFiltersLabel) { input(.clearFilters) }
                    .buttonStyle(.bordered)
                    .disabled(!view.canClearFilters)
                Button(view.refreshLabel) { input(.refresh) }
                    .buttonStyle(.bordered)
                    .disabled(!view.canRefresh)
                ReasonButton(
                    title: view.newIssueLabel, enabled: view.canCreate,
                    reason: view.createDisabledReason, prominent: true
                ) { input(.startNewIssue) }
            }
        }
    }

    private var repositoryMenu: some View {
        Menu {
            ForEach(Array(view.repositoryGroups.enumerated()), id: \.offset) { _, group in
                if let heading = group.heading {
                    Section(heading) { options(of: group) }
                } else {
                    Section { options(of: group) }
                }
            }
        } label: {
            Text(view.repositoryName).otFont(.body, weight: .medium)
        }
        .menuStyle(.button)
        .fixedSize()
        .disabled(!view.canPickRepository)
        .accessibilityLabel(view.repositoryLabel)
        .accessibilityValue(view.repositoryName)
    }

    private func options(of group: WorktreeScopeGroupView) -> some View {
        ForEach(group.options, id: \.key) { option in
            if let id = option.repositoryId {
                Button { input(.selectRepository(repositoryId: id)) } label: {
                    if option.selected {
                        Label(option.label, systemImage: "checkmark")
                    } else {
                        Text(option.label)
                    }
                }
            }
        }
    }

    // MARK: Rows

    private var rows: some View {
        Card {
            VStack(spacing: 0) {
                ForEach(Array(view.rows.enumerated()), id: \.element.key) { index, row in
                    if index > 0 { Divider().overlay(Tokens.Colors.border) }
                    Button { input(.openIssue(key: row.key)) } label: { IssueRow(row: row) }
                        .buttonStyle(.plain)
                }
            }
        }
        .opacity(view.stale ? 0.7 : 1)
    }
}

private struct IssueRow: View {
    let row: IssueRowView

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Text(row.displayKey).otFont(.caption, design: .monospaced)
                    .foregroundStyle(Tokens.Colors.textMuted)
                SoftPill(text: row.stateLabel, tone: row.stateTone)
            }
            Text(row.title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                .multilineTextAlignment(.leading)
            if !row.labels.isEmpty { LabelChips(labels: row.labels) }
            let meta = [row.assigneesLabel, row.updatedLabel].compactMap { $0 }.joined(separator: " · ")
            if !meta.isEmpty {
                Text(meta).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .multilineTextAlignment(.leading)
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(row.selected ? Tone.active.color.opacity(0.12) : Color.clear)
        .contentShape(Rectangle())
        .accessibilityAddTraits(row.selected ? .isSelected : [])
    }
}

/// Labels as small neutral pills that wrap.
private struct LabelChips: View {
    let labels: [IssueLabelView]
    private let scale = OTScale()

    var body: some View {
        WrapLayout(spacing: scale(.xs)) {
            ForEach(labels, id: \.name) { ColorChip(text: $0.name, color: $0.color, help: $0.description) }
        }
    }
}

// MARK: - Fields

/// A text field that commits on submit or when focus leaves, for filters.
private struct CommitField: View {
    let placeholder: String
    let value: String
    let onCommit: (String) -> Void

    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        TextField(placeholder, text: $draft, prompt: Text(placeholder))
            .labelsHidden()
            .focused($focused)
            .otField(focused: focused)
            .otFont(.body)
            #if os(iOS)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            #endif
            .onSubmit(commit)
            .onChange(of: focused) { _, isFocused in
                if !isFocused { commit() }
            }
            .onAppear { draft = value }
            .onChange(of: value) { _, new in
                if !focused { draft = new }
            }
    }

    private func commit() {
        guard draft != value else { return }
        onCommit(draft)
    }
}

/// A text field whose every change goes to the model (a draft). It follows the model's value when
/// that changes under it (a cleared composer), but never while the user is typing in it.
private struct DraftField: View {
    let label: String
    let placeholder: String
    let value: String
    var lines: ClosedRange<Int> = 1...1
    /// A counter the model bumps to ask for focus (quote reply); 0 never does.
    var focusToken: UInt64 = 0
    let onChange: (String) -> Void

    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        TextField(label, text: $draft, prompt: Text(placeholder), axis: .vertical)
            .labelsHidden()
            .lineLimit(lines)
            .focused($focused)
            .otField(focused: focused)
            .otFont(.body)
            .onAppear { draft = value }
            .onChange(of: focusToken) { _, new in
                if new != 0 {
                    draft = value
                    focused = true
                }
            }
            .onChange(of: draft) { _, new in
                if new != value { onChange(new) }
            }
            .onChange(of: value) { _, new in
                if !focused || new.isEmpty { draft = new }
            }
    }
}

// MARK: - Detail

private struct IssueDetailPane: View {
    let detail: IssueDetailView
    let picker: IssueChoicePickerView?
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                header
                transitions
                linkChat
                if let error = detail.error { Banner(text: error, tone: .danger) }
                body_
                comments
                composer
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .background(Tokens.Colors.surface)
        .issueDeleteDialog(detail.pendingDelete, send: send)
        .sheet(isPresented: Binding(
            get: { detail.duplicatePrompt != nil },
            set: { if !$0 && detail.duplicatePrompt != nil { send(.cancelDuplicate) } }
        )) {
            if let prompt = detail.duplicatePrompt {
                DuplicateSheet(prompt: prompt, send: send)
                    #if os(macOS)
                    .frame(width: 420)
                    #endif
            }
        }
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                Text(detail.displayKey).otFont(.body, design: .monospaced)
                    .foregroundStyle(Tokens.Colors.textMuted)
                Pill(text: detail.stateLabel, tone: detail.stateTone)
                if detail.pinned { Image(systemName: "pin.fill").foregroundStyle(Tokens.Colors.textMuted) }
                if detail.loading { ProgressView().controlSize(.small) }
            }
            Text(detail.title).otFont(.title).foregroundStyle(Tokens.Colors.text)
                .textSelection(.enabled)
            WrapLayoutRow { controls }
            if let byline = detail.byline {
                Text(byline).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if markdownIsSafeLink(url: detail.url), let url = URL(string: detail.url) {
                Link(detail.openLabel, destination: url).otFont(.body)
            }
        }
    }

    /// Assignees, labels, type and milestone: each a picker button where the tracker lets the
    /// viewer change it, plain otherwise.
    @ViewBuilder private var controls: some View {
        if let control = detail.assigneeControl {
            IssuePickerButton(control: control, picker: picker, send: send) { assignees }
        } else {
            OTHStack(spacing: .xs) { assignees }
        }
        if let yourself = detail.assignYourself {
            Button(yourself.label) { send(.assignYourself) }
                .otLinkButton()
                .otFont(.caption)
                .disabled(!yourself.enabled)
                .help(yourself.disabledReason ?? "")
        }
        if let control = detail.labelControl {
            IssuePickerButton(control: control, picker: picker, send: send) {
                if detail.labels.isEmpty {
                    Text(control.label).otFont(.caption)
                } else {
                    LabelChips(labels: detail.labels)
                }
            }
        } else if !detail.labels.isEmpty {
            LabelChips(labels: detail.labels)
        }
        if let control = detail.typeControl {
            IssuePickerButton(control: control, picker: picker, send: send) {
                Text(detail.issueType?.name ?? control.label).otFont(.caption)
            }
        } else if let kind = detail.issueType {
            ColorChip(text: kind.name, color: kind.color, help: kind.description)
        }
        if let control = detail.milestoneControl {
            IssuePickerButton(control: control, picker: picker, send: send) {
                Label(detail.milestone?.title ?? control.label, systemImage: "flag").otFont(.caption)
            }
        } else if let milestone = detail.milestone {
            Label(milestone.title, systemImage: "flag").otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .help(milestone.description ?? milestone.dueLabel ?? "")
        }
    }

    @ViewBuilder private var assignees: some View {
        ForEach(detail.assignees, id: \.id) { PickerAvatar(url: $0.avatarUrl, name: $0.login) }
        Text(detail.assigneesLabel).otFont(.caption)
            .foregroundStyle(Tokens.Colors.textMuted)
    }

    private var transitions: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Menu(detail.transitionsLabel) {
                    ForEach(detail.transitions, id: \.id) { move in
                        Button(move.label) { send(.transition(transitionId: move.id)) }
                    }
                }
                .menuStyle(.button)
                .fixedSize()
                .disabled(!detail.canTransition)
                if detail.transitionsLoading || detail.transitioning != nil {
                    ProgressView().controlSize(.small)
                }
            }
            if !detail.canTransition { Reason(text: detail.transitionDisabledReason) }
        }
    }

    private var linkChat: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Menu {
                    ForEach(detail.linkChatChoices, id: \.chatId) { choice in
                        Button(choice.title) { send(.linkToChat(chatId: choice.chatId)) }
                            .disabled(!detail.canLinkChat)
                    }
                    if !detail.linkChatChoices.isEmpty { Divider() }
                    Button(detail.linkNewChatLabel) { send(.linkToNewChat) }
                        .disabled(!detail.canLinkNewChat)
                } label: {
                    Label(detail.linkChatLabel, systemImage: "link")
                }
                .menuStyle(.button)
                .fixedSize()
                .disabled(detail.linkingChat || (!detail.canLinkChat && !detail.canLinkNewChat))
                .help(detail.linkChatDisabledReason ?? detail.linkNewChatDisabledReason ?? detail.linkChatLabel)
                if detail.linkingChat { ProgressView().controlSize(.small) }
            }
            if !detail.canLinkChat && !detail.canLinkNewChat {
                Reason(text: detail.linkChatDisabledReason ?? detail.linkNewChatDisabledReason)
            } else if !detail.canLinkChat, !detail.linkChatChoices.isEmpty {
                Reason(text: detail.linkChatDisabledReason)
            } else if !detail.canLinkNewChat {
                Reason(text: detail.linkNewChatDisabledReason)
            }
            if let status = detail.linkChatStatus {
                Text(status).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    @ViewBuilder private var body_: some View {
        if let edit = detail.editing {
            IssueEditor(edit: edit, send: send)
        } else if detail.body != nil || detail.bodyEmptyMessage != nil {
            Card {
                OTVStack(alignment: .leading, spacing: .sm) {
                    if let doc = detail.body {
                        MarkdownView(doc: doc)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    } else if let message = detail.bodyEmptyMessage {
                        Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                .otPadding(.md)
                .otPadding(.trailing, .xl)
                .frame(maxWidth: .infinity, alignment: .leading)
                .overlay(alignment: .topTrailing) {
                    if hasMenu(detail.menu) {
                        IssueItemMenu(menu: detail.menu, commentId: nil, send: send, intent: intent)
                            .otPadding(.sm)
                    }
                }
            }
            .issueContextMenu(detail.menu, commentId: nil, send: send, intent: intent)
        }
    }

    private var comments: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: detail.commentsHeading, count: detail.comments.isEmpty ? nil : detail.comments.count)
            if detail.comments.isEmpty, let message = detail.commentsEmptyMessage {
                Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(detail.comments, id: \.id) { comment in
                IssueCommentCard(comment: comment, send: send, intent: intent)
            }
        }
    }

    private var composer: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            DraftField(
                label: detail.commentLabel, placeholder: detail.commentPlaceholder,
                value: detail.commentDraft, lines: 3...10, focusToken: detail.commentFocus
            ) { send(.setCommentDraft(text: $0)) }
            OTHStack(alignment: .top, spacing: .sm) {
                ReasonButton(
                    title: detail.commentLabel, enabled: detail.canComment,
                    reason: detail.commentDisabledReason, prominent: true
                ) { send(.submitComment) }
                if detail.commentSending { ProgressView().controlSize(.small) }
            }
        }
    }
}

// MARK: - Comments, menus, editor

private func hasMenu(_ menu: IssueMenuView) -> Bool {
    !menu.copyActions.isEmpty || !menu.actions.isEmpty
}

/// One comment: author, time and the "…" menu; collapsed with its reason and a Show control when
/// hidden; an editor in place while it is being edited.
private struct IssueCommentCard: View {
    let comment: IssueCommentView
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    var body: some View {
        if let edit = comment.editing {
            IssueEditor(edit: edit, send: send)
        } else {
            let collapsed = comment.hiddenReason != nil && !comment.expanded
            Card {
                OTVStack(alignment: .leading, spacing: .sm) {
                    OTHStack(spacing: .sm) {
                        Text(comment.author).otFont(.body, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.text)
                        if let created = comment.createdLabel {
                            Text(created).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        OTSpacer(minLength: .sm)
                        if hasMenu(comment.menu) {
                            IssueItemMenu(menu: comment.menu, commentId: comment.id, send: send, intent: intent)
                        }
                    }
                    if let reason = comment.hiddenReason {
                        OTHStack(spacing: .sm) {
                            Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            if let label = comment.expandLabel {
                                Button(label) { send(.toggleHiddenComment(commentId: comment.id)) }
                                    .otLinkButton()
                                    .otFont(.caption)
                            }
                        }
                    }
                    if !collapsed {
                        MarkdownView(doc: comment.body)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .otPadding(.md)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .opacity(collapsed ? 0.7 : 1)
            .issueContextMenu(comment.menu, commentId: comment.id, send: send, intent: intent)
            .issueDeleteDialog(comment.pendingDelete, send: send)
        }
    }
}

/// The items of an issue's or comment's menu: the copy entries, then what can be done to it.
private struct IssueMenuItems: View {
    let menu: IssueMenuView
    let commentId: String?
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    var body: some View {
        ForEach(menu.copyActions, id: \.label) { item in
            Button(item.label) { intent(.copyText(text: item.text, label: item.toastLabel)) }
        }
        if !menu.copyActions.isEmpty && !menu.actions.isEmpty { Divider() }
        ForEach(menu.actions, id: \.label) { action in
            if action.id == .hide {
                Menu(action.label) {
                    ForEach(action.hideReasons, id: \.label) { choice in
                        Button(choice.label) {
                            if let commentId { send(.hideComment(commentId: commentId, reason: choice.reason)) }
                        }
                    }
                }
                .disabled(!action.enabled)
            } else {
                Button(role: action.destructive ? .destructive : nil) { run(action.id) } label: {
                    Text(action.label)
                }
                .disabled(!action.enabled)
                .help(action.disabledReason ?? "")
            }
        }
    }

    private func run(_ action: IssueAction) {
        switch action {
        // The whole body is quoted: SwiftUI's Markdown view gives no selection to quote.
        case .quoteReply: send(.quoteReply(commentId: commentId, selection: nil))
        case .referenceInNewIssue: send(.referenceInNewIssue(commentId: commentId))
        case .edit: send(.startEdit(commentId: commentId))
        case .pin: send(.pinIssue)
        case .unpin: send(.unpinIssue)
        case .unhide: if let commentId { send(.unhideComment(commentId: commentId)) }
        case .delete: send(.requestDelete(commentId: commentId))
        case .hide: break
        }
    }
}

/// The "…" button of an issue or comment card.
private struct IssueItemMenu: View {
    let menu: IssueMenuView
    let commentId: String?
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    var body: some View {
        Menu {
            IssueMenuItems(menu: menu, commentId: commentId, send: send, intent: intent)
        } label: {
            Image(systemName: "ellipsis")
                .frame(minWidth: 24, minHeight: 24)
                .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("More actions")
        .accessibilityLabel("More actions")
    }
}

private extension View {
    /// The same items as the "…" menu on right-click (macOS) and long-press (iOS).
    func issueContextMenu(
        _ menu: IssueMenuView, commentId: String?,
        send: @escaping (IssuesInput) -> Void, intent: @escaping (Intent) -> Void
    ) -> some View {
        contextMenu {
            if hasMenu(menu) {
                IssueMenuItems(menu: menu, commentId: commentId, send: send, intent: intent)
            }
        }
    }

    /// "Delete this …?": names what goes and that it cannot be undone. Confirm deletes; anything
    /// else (Cancel, Esc, a tap outside) cancels.
    func issueDeleteDialog(_ delete: IssueDeleteView?, send: @escaping (IssuesInput) -> Void) -> some View {
        modifier(IssueDeleteDialog(delete: delete, send: send))
    }
}

private struct IssueDeleteDialog: ViewModifier {
    let delete: IssueDeleteView?
    let send: (IssuesInput) -> Void
    /// Set when Confirm is pressed, so the dialog's dismissal is not also read as a cancel.
    @State private var confirmed = false

    func body(content: Content) -> some View {
        content
            .confirmationDialog(
                delete?.heading ?? "", isPresented: Binding(
                    get: { delete != nil },
                    set: { shown in
                        if !shown && delete != nil && !confirmed { send(.cancelDelete) }
                    }
                ), titleVisibility: .visible
            ) {
                if let delete {
                    Button(delete.confirmLabel, role: .destructive) {
                        confirmed = true
                        send(.confirmDelete)
                    }
                    .disabled(!delete.canConfirm)
                    Button(delete.cancelLabel, role: .cancel) {}
                }
            } message: {
                if let delete { Text(delete.message) }
            }
            .onChange(of: delete == nil) { _, gone in
                if gone { confirmed = false }
            }
    }
}

/// The editor that replaces a Markdown card: the title (for the issue) and the text, with Save and
/// Cancel. A failed save leaves it open with its text.
private struct IssueEditor: View {
    let edit: IssueEditView
    let send: (IssuesInput) -> Void

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(edit.heading).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
                if let title = edit.title {
                    DraftField(label: "Title", placeholder: "Title", value: title) {
                        send(.setEditDraft(title: $0, body: nil))
                    }
                    .disabled(edit.saving)
                }
                DraftField(label: edit.heading, placeholder: edit.heading, value: edit.body, lines: 6...16) {
                    send(.setEditDraft(title: nil, body: $0))
                }
                .disabled(edit.saving)
                OTHStack(alignment: .top, spacing: .sm) {
                    if edit.saving { ProgressView().controlSize(.small) }
                    OTSpacer(minLength: .md)
                    Button(edit.cancelLabel) { send(.cancelEdit) }
                        .keyboardShortcut(.cancelAction)
                        .disabled(edit.saving)
                    ReasonButton(
                        title: edit.saveLabel, enabled: edit.canSave,
                        reason: edit.saveDisabledReason, prominent: true
                    ) { send(.saveEdit) }
                }
            }
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// "Close as duplicate": asks for the original, then closes.
private struct DuplicateSheet: View {
    let prompt: DuplicatePromptView
    let send: (IssuesInput) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text(prompt.heading).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            if let error = prompt.error { Banner(text: error, tone: .danger) }
            OTVStack(alignment: .leading, spacing: .xs) {
                Text(prompt.label).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
                DraftField(label: prompt.label, placeholder: prompt.placeholder, value: prompt.draft) {
                    send(.setDuplicateDraft(text: $0))
                }
                .disabled(prompt.submitting)
                .onSubmit { if prompt.canSubmit { send(.submitDuplicate) } }
            }
            if let original = prompt.original {
                Text(original).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Reason(text: prompt.canSubmit ? nil : prompt.submitDisabledReason)
            OTHStack(spacing: .sm) {
                if prompt.submitting { ProgressView().controlSize(.small) }
                OTSpacer(minLength: .md)
                Button(prompt.cancelLabel) { send(.cancelDuplicate) }
                    .keyboardShortcut(.cancelAction)
                Button(prompt.submitLabel) { send(.submitDuplicate) }
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!prompt.canSubmit)
            }
        }
        .otPadding(.lg)
    }
}

/// Children in a wrapping row.
private struct WrapLayoutRow<Content: View>: View {
    @ViewBuilder let content: Content
    private let scale = OTScale()

    var body: some View {
        WrapLayout(spacing: scale(.xs)) { content }
    }
}

// MARK: - New issue

private struct NewIssueSheet: View {
    let view: NewIssueSheetView
    let picker: IssueChoicePickerView?
    let send: (IssuesInput) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text(view.heading).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            field(view.titleLabel) {
                DraftField(label: view.titleLabel, placeholder: view.titlePlaceholder, value: view.title) {
                    send(.setNewIssueTitle(text: $0))
                }
            }
            field(view.bodyLabel) {
                DraftField(
                    label: view.bodyLabel, placeholder: view.bodyPlaceholder, value: view.body, lines: 5...12
                ) { send(.setNewIssueBody(text: $0)) }
            }
            if let control = view.labelControl {
                field(view.labelsLabel) {
                    IssuePickerButton(control: control, picker: picker, send: send) {
                        if view.labels.isEmpty {
                            Text("None").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                        } else {
                            LabelChips(labels: view.labels)
                        }
                    }
                }
            }
            if let control = view.assigneeControl {
                field(view.assigneesLabel) {
                    IssuePickerButton(control: control, picker: picker, send: send) {
                        if view.assignees.isEmpty {
                            Text("Nobody").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        ForEach(view.assignees, id: \.id) { user in
                            PickerAvatar(url: user.avatarUrl, name: user.login)
                            Text(user.login).otFont(.body)
                        }
                    }
                }
            }
            FieldError(text: view.error)
            OTHStack(spacing: .sm) {
                if view.submitting { ProgressView().controlSize(.small) }
                OTSpacer(minLength: .md)
                Button(view.cancelLabel) { send(.cancelNewIssue) }
                    .keyboardShortcut(.cancelAction)
                Button(view.submitLabel) { send(.submitNewIssue) }
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!view.canSubmit)
            }
        }
        .otPadding(.lg)
    }

    private func field<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(label).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
            content()
        }
    }
}
