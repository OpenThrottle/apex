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
                    NewIssueSheet(view: sheet, send: input)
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
                    IssueDetailPane(detail: detail, send: input)
                        .id(detail.key)
                } else {
                    Image(systemName: "exclamationmark.circle")
                        .font(.system(size: 32))
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        } else if let detail = view.detail {
            IssueDetailPane(detail: detail, send: input)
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
                    view.assigneePlaceholder,
                    selection: Binding(
                        get: { view.assigneeChoices.first { $0.selected }?.mode ?? .anyone },
                        set: { input(.setAssigneeMode(mode: $0)) })
                ) {
                    ForEach(view.assigneeChoices, id: \.mode) { Text($0.label).tag($0.mode) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
                if view.showAssigneeText {
                    CommitField(placeholder: view.assigneePlaceholder, value: view.assigneeText) {
                        input(.assigneeCommitted(text: $0))
                    }
                }
            }
            CommitField(placeholder: view.labelPlaceholder, value: view.labelText) {
                input(.labelCommitted(text: $0))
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
    let labels: [String]
    private let scale = OTScale()

    var body: some View {
        WrapLayout(spacing: scale(.xs)) {
            ForEach(labels, id: \.self) { SoftPill(text: $0, tone: .neutral) }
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
    let send: (IssuesInput) -> Void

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
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                Text(detail.displayKey).otFont(.body, design: .monospaced)
                    .foregroundStyle(Tokens.Colors.textMuted)
                Pill(text: detail.stateLabel, tone: detail.stateTone)
                if detail.loading { ProgressView().controlSize(.small) }
            }
            Text(detail.title).otFont(.title).foregroundStyle(Tokens.Colors.text)
                .textSelection(.enabled)
            if !detail.labels.isEmpty { LabelChips(labels: detail.labels) }
            Text(detail.assigneesLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            if let byline = detail.byline {
                Text(byline).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if markdownIsSafeLink(url: detail.url), let url = URL(string: detail.url) {
                Link(detail.openLabel, destination: url).otFont(.body)
            }
        }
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
            FieldError(text: detail.transitionError)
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
            FieldError(text: detail.linkChatError)
        }
    }

    @ViewBuilder private var body_: some View {
        if let doc = detail.body {
            MarkdownView(doc: doc)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else if let message = detail.bodyEmptyMessage {
            Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
        }
    }

    private var comments: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: detail.commentsHeading, count: detail.comments.isEmpty ? nil : detail.comments.count)
            if detail.comments.isEmpty, let message = detail.commentsEmptyMessage {
                Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(Array(detail.comments.enumerated()), id: \.offset) { _, comment in
                Card {
                    OTVStack(alignment: .leading, spacing: .sm) {
                        OTHStack(spacing: .sm) {
                            Text(comment.author).otFont(.body, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.text)
                            if let created = comment.createdLabel {
                                Text(created).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            }
                        }
                        MarkdownView(doc: comment.body)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .otPadding(.md)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    private var composer: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            DraftField(
                label: detail.commentLabel, placeholder: detail.commentPlaceholder,
                value: detail.commentDraft, lines: 3...10
            ) { send(.setCommentDraft(text: $0)) }
            OTHStack(alignment: .top, spacing: .sm) {
                ReasonButton(
                    title: detail.commentLabel, enabled: detail.canComment,
                    reason: detail.commentDisabledReason, prominent: true
                ) { send(.submitComment) }
                if detail.commentSending { ProgressView().controlSize(.small) }
            }
            FieldError(text: detail.commentError)
        }
    }
}

// MARK: - New issue

private struct NewIssueSheet: View {
    let view: NewIssueSheetView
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
            field(view.labelsLabel) {
                DraftField(label: view.labelsLabel, placeholder: view.labelsPlaceholder, value: view.labels) {
                    send(.setNewIssueLabels(text: $0))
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
