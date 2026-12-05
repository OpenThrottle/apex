// The shared multi-select picker (OT plan 389a511d, decision g), lifted from the composer's target
// picker: a title, a search field and a scrolling body, plus the pieces a row is made of (an avatar
// or colour swatch, a title and subtitle with the query's highlight spans). `PickerShell` owns the
// search field and the keys (up and down move a highlight, space toggles it while the search box is
// empty, Return toggles when asked, Esc closes). The target picker and the issue pickers fill it with
// their own rows. It draws a popover on macOS and a sheet on iOS (`pickerPresentation`).

import SwiftUI

/// The frame of a picker: heading, optional caption, search field, and the body under it.
struct PickerShell<Content: View>: View {
    let title: String
    var caption: String?
    let placeholder: String
    /// The model's query; the field follows it when it changes under the user (a cleared search).
    let query: String
    let onQuery: (String) -> Void
    var enterToggles = false
    let onMove: (Int) -> Void
    /// Space with an empty search box: true when it toggled something.
    let onSpace: () -> Bool
    var onReturn: () -> Void = {}
    let onClose: () -> Void
    @ViewBuilder let content: Content

    @State private var text: String
    @FocusState private var searchFocused: Bool

    init(
        title: String, caption: String? = nil, placeholder: String, query: String,
        onQuery: @escaping (String) -> Void, enterToggles: Bool = false,
        onMove: @escaping (Int) -> Void, onSpace: @escaping () -> Bool,
        onReturn: @escaping () -> Void = {}, onClose: @escaping () -> Void,
        @ViewBuilder content: () -> Content
    ) {
        self.title = title
        self.caption = caption
        self.placeholder = placeholder
        self.query = query
        self.onQuery = onQuery
        self.enterToggles = enterToggles
        self.onMove = onMove
        self.onSpace = onSpace
        self.onReturn = onReturn
        self.onClose = onClose
        self.content = content()
        _text = State(initialValue: query)
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text(title).otFont(.headline)
            if let caption {
                Text(caption).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            searchField
            content
        }
        .onAppear { searchFocused = true }
        .onChange(of: query) { _, new in
            if new != text { text = new }
        }
        .onKeyPress(.downArrow) { onMove(1); return .handled }
        .onKeyPress(.upArrow) { onMove(-1); return .handled }
        .onKeyPress(.space) {
            guard text.isEmpty, onSpace() else { return .ignored }
            return .handled
        }
        .onKeyPress(.return) {
            guard enterToggles else { return .ignored }
            onReturn()
            return .handled
        }
        .onKeyPress(.escape) { onClose(); return .handled }
    }

    private var searchField: some View {
        OTHStack(spacing: .sm) {
            Image(systemName: "magnifyingglass").foregroundStyle(Tokens.Colors.textMuted)
            TextField(placeholder, text: $text)
                .textFieldStyle(.plain)
                .otFont(.body)
                .focused($searchFocused)
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif
                .onChange(of: text) { _, new in onQuery(new) }
            if !text.isEmpty {
                Button { text = "" } label: { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityLabel("Clear search")
            }
        }
        .otPadding(.sm)
        .otFieldSurface(focused: searchFocused, radius: Tokens.Radius.md)
    }
}

// MARK: - Rows

/// A row's avatar (the picture, or the first letter where there is none) or colour swatch.
struct PickerLeading: View {
    let avatarUrl: String?
    let swatch: ChipColorView?
    let name: String
    private let scale = OTScale()

    var body: some View {
        if avatarUrl != nil {
            PickerAvatar(url: avatarUrl, name: name)
        } else if let swatch {
            Circle()
                .fill(Color(hex: swatch.background) ?? Tokens.Colors.toneNeutral)
                .overlay(Circle().strokeBorder(Color(hex: swatch.foreground) ?? Tokens.Colors.border))
                .frame(width: scale(14), height: scale(14))
        }
    }
}

/// A person's picture, with their initial on a neutral disc until it loads or where there is none.
struct PickerAvatar: View {
    let url: String?
    let name: String
    var size: CGFloat = 18
    private let scale = OTScale()

    private var source: URL? {
        guard let url, let parsed = URL(string: url), ["http", "https"].contains(parsed.scheme) else {
            return nil
        }
        return parsed
    }

    var body: some View {
        AsyncImage(url: source) { phase in
            if case let .success(image) = phase {
                image.resizable().scaledToFill()
            } else {
                initial
            }
        }
        .frame(width: scale(size), height: scale(size))
        .clipShape(Circle())
        .accessibilityLabel(name)
    }

    private var initial: some View {
        Text(name.first.map { String($0).uppercased() } ?? "")
            .otFont(.caption, weight: .semibold)
            .foregroundStyle(Tokens.Colors.textMuted)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Tokens.Colors.border)
    }
}

/// A tracker's label (or type) as a small capsule in its own colour, or neutral where it has none.
struct ColorChip: View {
    let text: String
    let color: ChipColorView?
    var help: String?

    var body: some View {
        Group {
            if let color, let background = Color(hex: color.background) {
                Text(text)
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Color(hex: color.foreground) ?? .white)
                    .otPadding(.vertical, .xxs)
                    .otPadding(.horizontal, .sm)
                    .background(background, in: Capsule())
            } else {
                SoftPill(text: text, tone: .neutral)
            }
        }
        .help(help ?? "")
    }
}

/// One row of an issue picker: a check box (a radio where one choice is allowed), the avatar or
/// swatch, the title and subtitle with the query highlighted, and why it is off.
struct PickerChoiceRow: View {
    let row: PickerRowView
    let single: Bool
    let toggle: () -> Void

    private var icon: String {
        if single { return row.checked ? "largecircle.fill.circle" : "circle" }
        return row.checked ? "checkmark.square.fill" : "square"
    }

    var body: some View {
        let disabled = row.disabledReason != nil && !row.checked
        Button(action: toggle) {
            OTHStack(alignment: .top, spacing: .sm) {
                Image(systemName: icon)
                    .foregroundStyle(row.checked ? OTTheme.toneActive : Tokens.Colors.textMuted)
                    .accessibilityHidden(true)
                PickerLeading(avatarUrl: row.avatarUrl, swatch: row.swatch, name: row.title)
                OTVStack(alignment: .leading, spacing: .xxs) {
                    Text(highlighted(row.title, row.titleHighlights, base: Tokens.Colors.text))
                        .otFont(.body)
                        .lineLimit(1)
                    if let subtitle = row.subtitle {
                        Text(highlighted(subtitle, row.subtitleHighlights, base: Tokens.Colors.textMuted))
                            .otFont(.caption)
                            .lineLimit(2)
                    }
                    if let reason = row.disabledReason {
                        Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                    }
                }
                OTSpacer(minLength: .sm)
            }
            .otPadding(.vertical, points: 3)
            .otPadding(.horizontal, .sm)
            .background(
                row.highlighted ? OTTheme.toneActive.opacity(0.12) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .help(row.subtitle ?? "")
        .accessibilityAddTraits(row.checked ? .isSelected : [])
        .id(row.id)
    }
}

// MARK: - Presentation

extension View {
    /// A popover on macOS and a sheet on iOS, where the picker has room.
    func pickerPresentation<Picker: View>(
        isPresented: Binding<Bool>, @ViewBuilder content: @escaping () -> Picker
    ) -> some View {
        #if os(macOS)
        popover(isPresented: isPresented, arrowEdge: .bottom, content: content)
        #else
        sheet(isPresented: isPresented) {
            content().presentationDetents([.medium, .large])
        }
        #endif
    }
}

/// The issue pickers' trigger: a quiet bordered control that sends `openPicker` and presents the
/// model's picker while it is this control's kind.
struct IssuePickerButton<Label: View>: View {
    let control: IssueControlView
    let picker: IssueChoicePickerView?
    let send: (IssuesInput) -> Void
    @ViewBuilder let label: Label

    var body: some View {
        Button { send(.openPicker(kind: control.kind)) } label: {
            OTHStack(spacing: .xs) { label }
                .otPadding(.horizontal, .sm)
                .otPadding(.vertical, .xxs)
                .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
                .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!control.enabled)
        .help(control.enabled ? control.label : control.disabledReason ?? control.label)
        .accessibilityLabel(control.label)
        .pickerPresentation(isPresented: Binding(
            get: { picker?.kind == control.kind },
            set: { if !$0, picker?.kind == control.kind { send(.closePicker) } }
        )) {
            if let picker { IssueChoicePicker(picker: picker, send: send) }
        }
    }
}

/// An open assignee, label, type or milestone picker over the model's rows. Closing it (Esc, a click
/// outside, Done) applies what changed.
struct IssueChoicePicker: View {
    let picker: IssueChoicePickerView
    let send: (IssuesInput) -> Void
    var body: some View {
        let view = picker.picker
        PickerShell(
            title: picker.title, placeholder: picker.searchPlaceholder, query: view.query,
            onQuery: { send(.setPickerQuery(text: $0)) }, enterToggles: true,
            onMove: { send(.movePickerHighlight(delta: Int32($0))) },
            onSpace: {
                guard view.highlighted != nil else { return false }
                send(.togglePickerHighlighted)
                return true
            },
            onReturn: { send(.togglePickerHighlighted) },
            onClose: { send(.closePicker) }
        ) {
            if picker.loading { ProgressView().controlSize(.small) }
            if let yourself = picker.assignYourself {
                Button(yourself.label) { send(.assignYourself) }
                    .otLinkButton()
                    .disabled(!yourself.enabled)
                    .help(yourself.disabledReason ?? "")
            }
            ScrollViewReader { proxy in
                ScrollView {
                    OTLazyVStack(alignment: .leading, spacing: .xs) {
                        ForEach(view.rows, id: \.id) { row in
                            PickerChoiceRow(row: row, single: view.single) {
                                send(.togglePickerRow(id: row.id))
                            }
                        }
                        if let message = view.emptyMessage {
                            Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                                .otPadding(.sm)
                        }
                    }
                }
                .onChange(of: view.highlighted) { _, id in
                    if let id { proxy.scrollTo(id) }
                }
            }
            .frame(minHeight: 140, maxHeight: 320)
            Reason(text: picker.applyDisabledReason)
            OTHStack(spacing: .sm) {
                if picker.canClear && view.checkedCount > 0 {
                    Button(picker.clearLabel) { send(.clearPicker) }.otLinkButton()
                }
                OTSpacer(minLength: .sm)
                Button("Done") { send(.closePicker) }
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
            }
        }
        .otPadding(.md)
        #if os(macOS)
        .frame(width: 360)
        #endif
    }
}

extension View {
    /// A button drawn as a link (macOS) or a plain tinted text button (iOS, which has no link style).
    func otLinkButton() -> some View {
        #if os(macOS)
        buttonStyle(.link)
        #else
        buttonStyle(.borderless)
        #endif
    }
}
