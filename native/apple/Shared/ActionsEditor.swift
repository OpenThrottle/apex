// A repository's Actions (plan 69db36ec), macOS only: its project actions in order with their
// shortcuts, and the form to add or change one. Every string, error and `can_*` flag arrives in the
// `ActionsSettingsView`; this file only draws and sends `Intent.actions`.

#if os(macOS)
import SwiftUI

struct ActionsBlock: View {
    let view: ActionsSettingsView
    let send: (Intent) -> Void

    private func actions(_ input: ActionsInput) {
        send(.actions(repositoryId: view.repositoryId, input: input))
    }

    var body: some View {
        PageCard(
            title: view.labels.title, note: view.labels.note, count: view.countLabel
        ) {
            if view.loading {
                body(view.labels.loading)
            } else if view.rows.isEmpty && view.form == nil {
                body(view.labels.empty)
            } else if !view.rows.isEmpty {
                ForEach(view.rows, id: \.actionId) { row in
                    Divider().overlay(Tokens.Colors.border)
                    ActionRow(row: row, labels: view.labels, actions: actions)
                }
            }
            if let form = view.form {
                Divider().overlay(Tokens.Colors.border)
                ActionForm(form: form, labels: view.labels, working: view.working, actions: actions)
                    .id(form.actionId ?? "")
            } else {
                Divider().overlay(Tokens.Colors.border)
                ReasonButton(
                    title: view.labels.add, enabled: view.canAdd, reason: view.addDisabledReason
                ) { actions(.new) }
                .otPadding(.horizontal, .lg)
                .otPadding(.vertical, .md)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    private func body(_ text: String) -> some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                .otPadding(.horizontal, .lg)
                .otPadding(.vertical, .md)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

private struct ActionRow: View {
    let row: ActionSettingsRowView
    let labels: ActionsLabelsView
    let actions: (ActionsInput) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            Button { actions(.edit(actionId: row.actionId)) } label: {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    OTHStack(spacing: .sm) {
                        Text(row.name).otFont(.body, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.text)
                        if let hint = row.shortcutHint { KeyChip(text: hint) }
                    }
                    Text(row.command)
                        .otFont(.mono)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!row.canEdit)
            .help(row.editHelp)
            iconButton("chevron.up", label: row.moveUpLabel, help: labels.moveUpHelp, enabled: row.canMoveUp) {
                actions(.moveUp(actionId: row.actionId))
            }
            iconButton("chevron.down", label: row.moveDownLabel, help: labels.moveDownHelp, enabled: row.canMoveDown) {
                actions(.moveDown(actionId: row.actionId))
            }
            iconButton("xmark", label: row.deleteLabel, help: labels.deleteHelp, enabled: row.canDelete) {
                actions(.delete(actionId: row.actionId))
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .lg)
    }

    private func iconButton(
        _ symbol: String, label: String, help: String, enabled: Bool, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) { Image(systemName: symbol).frame(width: 16) }
            .buttonStyle(.borderless)
            .disabled(!enabled)
            .help(help)
            .accessibilityLabel(label)
    }
}

/// A shortcut as keycaps, such as "⌘⌥R".
struct KeyChip: View {
    let text: String

    var body: some View {
        Text(text)
            .otFont(.caption, weight: .medium)
            .foregroundStyle(Tokens.Colors.textMuted)
            .otPadding(.vertical, .xxs)
            .otPadding(.horizontal, .sm)
            .background(Tokens.Colors.surface, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
    }
}

private struct ActionForm: View {
    let form: ActionFormView
    let labels: ActionsLabelsView
    let working: Bool
    let actions: (ActionsInput) -> Void
    @State private var name: String
    @State private var command: String
    @State private var shortcut: String

    init(
        form: ActionFormView, labels: ActionsLabelsView, working: Bool,
        actions: @escaping (ActionsInput) -> Void
    ) {
        self.form = form
        self.labels = labels
        self.working = working
        self.actions = actions
        // The model lags typing by a frame, so the fields hold their own text.
        _name = State(initialValue: form.name)
        _command = State(initialValue: form.command)
        _shortcut = State(initialValue: form.shortcut)
    }

    var body: some View {
        Group {
            OTVStack(alignment: .leading, spacing: .md) {
                Text(form.title).otFont(.headline).foregroundStyle(Tokens.Colors.text)
                field(labels.name, error: form.nameError, hint: nil) {
                    TextField(labels.namePlaceholder, text: $name)
                        .textFieldStyle(.roundedBorder)
                        .onChange(of: name) { _, text in actions(.setName(text: text)) }
                }
                field(labels.command, error: form.commandError, hint: labels.commandHint) {
                    TextField(labels.commandPlaceholder, text: $command, axis: .vertical)
                        .lineLimit(3...6)
                        .textFieldStyle(.roundedBorder)
                        .font(.otMono(size: Tokens.FontSize.mono))
                        .onChange(of: command) { _, text in actions(.setCommand(text: text)) }
                }
                field(labels.shortcut, error: form.shortcutError, hint: labels.shortcutHint) {
                    OTHStack(spacing: .md) {
                        TextField(labels.shortcutPlaceholder, text: $shortcut)
                            .textFieldStyle(.roundedBorder)
                            .font(.otMono(size: Tokens.FontSize.mono))
                            .onChange(of: shortcut) { _, text in actions(.setShortcut(text: text)) }
                        if let preview = form.shortcutPreview { KeyChip(text: preview) }
                    }
                }
                if let error = form.error { Banner(text: error, tone: .danger) }
                OTHStack(spacing: .md) {
                    Button(labels.save) { actions(.save) }
                        .buttonStyle(.borderedProminent)
                        .tint(OTTheme.toneActive)
                        .disabled(!form.canSave || working)
                        .help(form.saveDisabledReason ?? "")
                    Button(labels.cancel) { actions(.cancel) }
                        .buttonStyle(.bordered)
                }
                if !form.canSave, let reason = form.saveDisabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            .otPadding(.horizontal, .lg)
            .otPadding(.vertical, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func field<Content: View>(
        _ label: String, error: String?, hint: String?, @ViewBuilder content: () -> Content
    ) -> some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(label).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            content()
            if let error {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
            } else if let hint {
                Text(hint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }
}
#endif
