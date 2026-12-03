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
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                Text("Actions").otFont(.headline).foregroundStyle(Tokens.Colors.text)
                Text(view.countLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
            if view.loading {
                Text("Loading actions…").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            } else if view.rows.isEmpty && view.form == nil {
                Text("No actions yet: add a command to run in this repository's checkout")
                    .otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            } else if !view.rows.isEmpty {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.rows.enumerated()), id: \.element.actionId) { index, row in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            ActionRow(row: row, actions: actions)
                        }
                    }
                }
            }
            if let form = view.form {
                ActionForm(form: form, working: view.working, actions: actions)
                    .id(form.actionId ?? "")
            } else {
                ReasonButton(
                    title: "Add action", enabled: view.canAdd, reason: view.addDisabledReason
                ) { actions(.new) }
            }
        }
    }
}

private struct ActionRow: View {
    let row: ActionSettingsRowView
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
            .help("Edit \(row.name)")
            iconButton("chevron.up", label: "Move \(row.name) up", help: "Move up", enabled: row.canMoveUp) {
                actions(.moveUp(actionId: row.actionId))
            }
            iconButton("chevron.down", label: "Move \(row.name) down", help: "Move down", enabled: row.canMoveDown) {
                actions(.moveDown(actionId: row.actionId))
            }
            iconButton("xmark", label: "Delete \(row.name)", help: "Delete", enabled: row.canDelete) {
                actions(.delete(actionId: row.actionId))
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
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
    let working: Bool
    let actions: (ActionsInput) -> Void
    @State private var name: String
    @State private var command: String
    @State private var shortcut: String

    init(form: ActionFormView, working: Bool, actions: @escaping (ActionsInput) -> Void) {
        self.form = form
        self.working = working
        self.actions = actions
        // The model lags typing by a frame, so the fields hold their own text.
        _name = State(initialValue: form.name)
        _command = State(initialValue: form.command)
        _shortcut = State(initialValue: form.shortcut)
    }

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .md) {
                Text(form.title).otFont(.headline).foregroundStyle(Tokens.Colors.text)
                field("Name", error: form.nameError, hint: nil) {
                    TextField("Run tests", text: $name)
                        .textFieldStyle(.roundedBorder)
                        .onChange(of: name) { _, text in actions(.setName(text: text)) }
                }
                field("Command", error: form.commandError, hint: "Runs in a shell, in the repository's checkout.") {
                    TextField("cargo nextest run", text: $command, axis: .vertical)
                        .lineLimit(3...6)
                        .textFieldStyle(.roundedBorder)
                        .font(.otMono(size: Tokens.FontSize.mono))
                        .onChange(of: command) { _, text in actions(.setCommand(text: text)) }
                }
                field(
                    "Shortcut", error: form.shortcutError,
                    hint: "Optional: ⌘ plus ⌥, ⇧ or ⌃ and a key, such as cmd+alt+r."
                ) {
                    OTHStack(spacing: .md) {
                        TextField("cmd+alt+r", text: $shortcut)
                            .textFieldStyle(.roundedBorder)
                            .font(.otMono(size: Tokens.FontSize.mono))
                            .onChange(of: shortcut) { _, text in actions(.setShortcut(text: text)) }
                        if let preview = form.shortcutPreview { KeyChip(text: preview) }
                    }
                }
                if let error = form.error { Banner(text: error, tone: .danger) }
                OTHStack(spacing: .md) {
                    Button("Save") { actions(.save) }
                        .buttonStyle(.borderedProminent)
                        .tint(OTTheme.toneActive)
                        .disabled(!form.canSave || working)
                        .help(form.saveDisabledReason ?? "")
                    Button("Cancel") { actions(.cancel) }
                        .buttonStyle(.bordered)
                }
                if !form.canSave, let reason = form.saveDisabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            .otPadding(.md)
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
