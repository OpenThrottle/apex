// Settings row components: section headings, cards, rows with their controls, the "Advanced"
// disclosure and the scope bar. They take the app-core view structs (`Worktree*View`) so a screen
// only maps their closures to intents. No screens here.

import SwiftUI

// MARK: - Layout

// The settings pages share one heading scale and draw no page title (the sidebar, or the iOS
// navigation title, names the page): `SettingsSectionHeading` over each card or Form section, and
// `SettingsSubheading` over a group inside a section. The Dioxus app's `h3.ws-heading` and
// `h4.ws-subheading` (settings_rows.rs) match them.

/// A heading above a settings card.
struct SettingsSectionHeading: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .otFont(.headline, weight: .semibold)
            .foregroundStyle(Tokens.Colors.text)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A heading above one group inside a settings section.
struct SettingsSubheading: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(text)
            .otFont(.body, weight: .semibold)
            .foregroundStyle(Tokens.Colors.text)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A grouped Form's section under a `SettingsSectionHeading`, in place of the system's header, so
/// the Form pages (General, Agents, Devices) head their sections like the card pages do.
struct SettingsFormSection<Content: View>: View {
    let title: String
    @ViewBuilder var content: Content

    init(_ title: String, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    var body: some View {
        Section {
            content
        } header: {
            SettingsSectionHeading(title)
        }
    }
}

/// One row of a `SettingsCard` whose content the caller lays out (the Appearance page's): the
/// card's hairline on its top edge and the row padding every other settings row has.
struct SettingsPlainRow<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            content
                .otPadding(.vertical, .md)
                .otPadding(.horizontal, .lg)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// A rounded, bordered, raised card holding rows. Each row draws a hairline on its top edge; the card
/// shifts its content up by that line and clips it, so the first row shows none.
struct SettingsCard<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) { content }
            .otPadding(.top, points: -1)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Tokens.Colors.surfaceRaised)
            .clipShape(RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .overlay(
                RoundedRectangle(cornerRadius: Tokens.Radius.md)
                    .strokeBorder(Tokens.Colors.border, lineWidth: 1)
            )
    }
}

/// The title, description, source label, Reset button and error of a field, with its control to the
/// right (macOS, vertically centred) or below the text when the width is narrow (iOS).
struct SettingsRow<Control: View>: View {
    let info: WorktreeFieldInfo
    var onReset: (() -> Void)?
    @ViewBuilder var control: Control

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            layout
                .otPadding(.vertical, .md)
                .otPadding(.horizontal, .lg)
        }
        .disabled(!info.enabled)
        .opacity(info.enabled ? 1 : 0.55)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder private var layout: some View {
        #if os(macOS)
        OTHStack(alignment: .center, spacing: .lg) {
            labels
            OTSpacer(minLength: .md)
            control
        }
        #else
        ViewThatFits(in: .horizontal) {
            OTHStack(alignment: .center, spacing: .lg) {
                labels
                OTSpacer(minLength: .md)
                control
            }
            OTVStack(alignment: .leading, spacing: .sm) {
                labels
                control
            }
        }
        #endif
    }

    private var labels: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(info.label)
                .otFont(.body, weight: .medium)
                .foregroundStyle(Tokens.Colors.text)
            if !info.description.isEmpty {
                Text(info.description)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let error = info.error {
                Text(error)
                    .otFont(.caption)
                    .foregroundStyle(Tone.danger.color)
                    .fixedSize(horizontal: false, vertical: true)
            }
            sourceLine
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(info.label)
        .accessibilityHint(info.description)
    }

    @ViewBuilder private var sourceLine: some View {
        if info.source != .default || info.canReset {
            OTHStack(spacing: .sm) {
                if !info.sourceLabel.isEmpty {
                    Text(info.sourceLabel)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                if info.canReset, let onReset {
                    Button(info.resetLabel, action: onReset)
                        .buttonStyle(.borderless)
                        .otFont(.caption)
                        .foregroundStyle(Tone.active.color)
                }
            }
        }
    }
}

/// Width of a text control on the Mac; on iOS it takes what the row leaves.
private let controlWidth: CGFloat = 270

// MARK: - Rows

/// A row with a switch.
struct SettingsToggleRow: View {
    let view: WorktreeToggleView
    let onToggle: (Bool) -> Void
    var onReset: (() -> Void)?

    var body: some View {
        SettingsRow(info: view.info, onReset: onReset) {
            Toggle(view.info.label, isOn: Binding(get: { view.on }, set: onToggle))
                .labelsHidden()
                .toggleStyle(.switch)
                .accessibilityLabel(view.info.label)
                .accessibilityHint(view.info.description)
        }
    }
}

/// A row with a menu picker.
struct SettingsChoiceRow: View {
    let view: WorktreeChoiceView
    let onSelect: (String) -> Void
    var onReset: (() -> Void)?

    var body: some View {
        SettingsRow(info: view.info, onReset: onReset) {
            Picker(view.info.label, selection: Binding(get: { view.selected }, set: onSelect)) {
                ForEach(view.options, id: \.id) { option in
                    Text(option.label).tag(option.id)
                }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .fixedSize()
            .accessibilityLabel(view.info.label)
            .accessibilityHint(view.info.description)
        }
    }
}

/// A row with a text field. It edits a local draft and commits on submit or when focus leaves, never
/// per keystroke. A refused value stays in the field.
struct SettingsTextRow: View {
    let view: WorktreeTextView
    let onCommit: (String) -> Void
    var onReset: (() -> Void)?

    @State private var draft = ""
    @FocusState private var focused: Bool

    /// What the field should show when nothing is being edited.
    private var shown: String { view.rejectedValue ?? view.value }

    var body: some View {
        SettingsRow(info: view.info, onReset: onReset) {
            // A grouped Form on the Mac turns a TextField's title into a leading label and
            // right-aligns the text: hide the label and pass the placeholder as the prompt.
            TextField(view.info.label, text: $draft, prompt: Text(view.placeholder))
                .labelsHidden()
                .textFieldStyle(.plain)
                .lineLimit(1)
                .multilineTextAlignment(.leading)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.text)
                .otField(focused: focused)
                #if os(macOS)
                .frame(width: controlWidth)
                #else
                .frame(minWidth: 140, maxWidth: controlWidth)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif
                .focused($focused)
                .onSubmit(commit)
                .onChange(of: focused) { _, isFocused in
                    if !isFocused { commit() }
                }
                .accessibilityLabel(view.info.label)
                .accessibilityHint(view.info.description)
        }
        .onAppear { draft = shown }
        .onChange(of: shown) { _, new in
            if !focused { draft = new }
        }
    }

    private func commit() {
        guard draft != shown else { return }
        onCommit(draft)
    }
}

/// The "number with Off" row: when off, a secondary "Off" label beside the switch; when on, a small
/// number field and its unit.
struct SettingsInactiveRow: View {
    let view: WorktreeInactiveView
    let onToggle: (Bool) -> Void
    let onCommitDays: (UInt32) -> Void
    var onReset: (() -> Void)?

    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        SettingsRow(info: view.info, onReset: onReset) {
            OTHStack(spacing: .sm) {
                if view.on {
                    TextField(view.info.label, text: $draft)
                        .labelsHidden()
                        .textFieldStyle(.plain)
                        .multilineTextAlignment(.trailing)
                        .otFont(.body)
                        .foregroundStyle(Tokens.Colors.text)
                        .otField(focused: focused)
                        .frame(width: 64)
                        #if os(iOS)
                        .keyboardType(.numberPad)
                        #endif
                        .focused($focused)
                        .onSubmit(commit)
                        .onChange(of: focused) { _, isFocused in
                            if !isFocused { commit() }
                        }
                        .accessibilityLabel(view.info.label)
                        .accessibilityHint(view.info.description)
                    Text(view.unitLabel)
                        .otFont(.body)
                        .foregroundStyle(Tokens.Colors.textMuted)
                } else {
                    Text(view.offLabel)
                        .otFont(.body)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                Toggle(view.info.label, isOn: Binding(get: { view.on }, set: onToggle))
                    .labelsHidden()
                    .toggleStyle(.switch)
                    .accessibilityLabel(view.info.label)
                    .accessibilityHint(view.info.description)
            }
        }
        .onAppear { draft = String(view.days) }
        .onChange(of: view.days) { _, new in
            if !focused { draft = String(new) }
        }
    }

    /// Parse the draft; non-numeric text and values under the minimum snap back to the shown value.
    private func commit() {
        guard let days = UInt32(draft.trimmingCharacters(in: .whitespaces)), days >= view.minDays else {
            draft = String(view.days)
            return
        }
        draft = String(days)
        if days != view.days { onCommitDays(days) }
    }
}

// MARK: - Advanced

/// The "Advanced" disclosure inside a card: a chevron and label, with the child rows below it in the
/// same card while expanded.
struct SettingsAdvanced<Content: View>: View {
    let view: WorktreeAdvancedView
    let onToggle: (Bool) -> Void
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            Button { onToggle(!view.expanded) } label: {
                OTHStack(spacing: .sm) {
                    Image(systemName: "chevron.right")
                        .font(.system(size: Tokens.FontSize.caption, weight: .semibold))
                        .rotationEffect(.degrees(view.expanded ? 90 : 0))
                    Text(view.title).otFont(.body)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(Tokens.Colors.textMuted)
                .otPadding(.vertical, .md)
                .otPadding(.horizontal, .lg)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(view.title)
            .accessibilityValue(view.expanded ? "Expanded" : "Collapsed")
            .accessibilityAddTraits(.isButton)
            if view.expanded { content }
        }
    }
}

// MARK: - Scope bar

/// "Applying settings for" and a compact menu of the scope, grouped: a first group with no heading,
/// then project names, then "Other repositories".
struct SettingsScopeBar: View {
    let prompt: String
    let groups: [WorktreeScopeGroupView]
    let onSelect: (WorktreeScopeOptionView) -> Void

    private var current: String {
        groups.flatMap(\.options).first(where: \.selected)?.label ?? ""
    }

    var body: some View {
        OTHStack(spacing: .sm) {
            Text(prompt)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
            Menu {
                ForEach(Array(groups.enumerated()), id: \.offset) { _, group in
                    if let heading = group.heading {
                        Section(heading) { options(of: group) }
                    } else {
                        Section { options(of: group) }
                    }
                }
            } label: {
                Text(current).otFont(.body, weight: .medium)
            }
            .menuStyle(.button)
            .fixedSize()
            .accessibilityLabel(prompt)
            .accessibilityValue(current)
            Spacer(minLength: 0)
        }
    }

    private func options(of group: WorktreeScopeGroupView) -> some View {
        ForEach(group.options, id: \.key) { option in
            Button { onSelect(option) } label: {
                if option.selected {
                    Label(option.label, systemImage: "checkmark")
                } else {
                    Text(option.label)
                }
            }
        }
    }
}

// MARK: - Previews

#if DEBUG
private func previewInfo(
    _ field: WorktreeField, _ label: String, _ description: String,
    source: WorktreeSourceKind = .default, sourceLabel: String = "", canReset: Bool = false,
    enabled: Bool = true, error: String? = nil
) -> WorktreeFieldInfo {
    WorktreeFieldInfo(
        field: field, label: label, description: description, source: source,
        sourceLabel: sourceLabel, canReset: canReset, resetLabel: "Reset", enabled: enabled,
        error: error
    )
}

private struct SettingsRowsPreview: View {
    @State private var expanded = true
    @State private var on = true
    @State private var days: UInt32 = 14
    @State private var inactiveOn = false
    @State private var choice = "plan"

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                SettingsScopeBar(
                    prompt: "Applying settings for",
                    groups: [
                        WorktreeScopeGroupView(heading: nil, options: [
                            WorktreeScopeOptionView(key: "all", repositoryId: nil, label: "All repositories", selected: true)
                        ]),
                        WorktreeScopeGroupView(heading: "Other repositories", options: [
                            WorktreeScopeOptionView(key: "r1", repositoryId: "r1", label: "apex", selected: false)
                        ]),
                    ],
                    onSelect: { _ in }
                )
                SettingsSectionHeading("Creation")
                SettingsCard {
                    SettingsTextRow(
                        view: WorktreeTextView(
                            info: previewInfo(.location, "Location", "Where new worktrees are created.",
                                              source: .inherited, sourceLabel: "Inherited from all repositories", canReset: true),
                            value: "~/worktrees", placeholder: "~/worktrees", rejectedValue: nil),
                        onCommit: { _ in })
                    SettingsToggleRow(
                        view: WorktreeToggleView(
                            info: previewInfo(.submodules, "Submodules", "Initialise submodules in new worktrees.",
                                              error: "Could not read the setting."),
                            on: on),
                        onToggle: { on = $0 })
                    SettingsChoiceRow(
                        view: WorktreeChoiceView(
                            info: previewInfo(.branchNaming, "Branch naming", "How branches are named."),
                            options: [
                                WorktreeChoiceOptionView(id: "plan", label: "Plan title"),
                                WorktreeChoiceOptionView(id: "id", label: "Plan id"),
                            ],
                            selected: choice),
                        onSelect: { choice = $0 })
                    SettingsAdvanced(
                        view: WorktreeAdvancedView(group: .creation, title: "Advanced", expanded: expanded),
                        onToggle: { expanded = $0 }
                    ) {
                        SettingsToggleRow(
                            view: WorktreeToggleView(
                                info: previewInfo(.startFromRemote, "Start from remote", "Branch from the remote default.",
                                                  enabled: false),
                                on: false),
                            onToggle: { _ in })
                    }
                }
                SettingsSectionHeading("Cleanup")
                SettingsCard {
                    SettingsInactiveRow(
                        view: WorktreeInactiveView(
                            info: previewInfo(.deleteWithDeleted, "Delete when inactive", "Remove worktrees nobody has touched."),
                            on: inactiveOn, days: days, offLabel: "Off", unitLabel: "days", minDays: 1),
                        onToggle: { inactiveOn = $0 },
                        onCommitDays: { days = $0 })
                }
            }
            .otPadding(.xl)
        }
        .background(Tokens.Colors.surface)
    }
}

#Preview("Settings rows") { SettingsRowsPreview() }
#endif
