// The chat composer: a growing text field, a toolbar of system menus (model, effort, access) and a
// popover for the targets, the full-access warning, a "Remember" toggle and the send button. Return
// sends and Shift+Return adds a newline on the Mac. Everything the controls offer, and whether they
// are enabled, comes from `ComposerView`.

import SwiftUI

struct ChatComposer: View {
    let composer: ComposerView
    let send: (Intent) -> Void

    /// The text being typed. The model's draft only feeds it when it is cleared (after a send) or
    /// restored into an empty field, so a late echo of the draft never overwrites fresh typing.
    @State private var text: String
    @State private var showTargets = false
    @FocusState private var focused: Bool

    init(composer: ComposerView, send: @escaping (Intent) -> Void) {
        self.composer = composer
        self.send = send
        _text = State(initialValue: composer.draft)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            if let error = composer.setupError ?? composer.error {
                Label(error, systemImage: "exclamationmark.circle.fill")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.toneDanger)
            }
            field
            toolbar
            if let warning = composer.warning {
                Label(warning, systemImage: "exclamationmark.triangle.fill")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.toneWarning)
            }
        }
        .padding(Tokens.Space.md)
        .frame(maxWidth: 820)
        .frame(maxWidth: .infinity)
        .onChange(of: composer.draft) { _, draft in
            if draft.isEmpty || text.isEmpty { text = draft }
        }
    }

    private var field: some View {
        TextField("Message \(composer.driverName)", text: $text, axis: .vertical)
            .otFont(.body)
            .textFieldStyle(.plain)
            .lineLimit(1...8)
            .focused($focused)
            .disabled(!composer.canEdit)
            .padding(Tokens.Space.sm + 2)
            .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .overlay(
                RoundedRectangle(cornerRadius: Tokens.Radius.md)
                    .stroke(focused ? Tokens.Colors.toneActive : Tokens.Colors.border)
            )
            .onChange(of: text) { _, new in send(.setChatDraft(text: new)) }
            #if os(macOS)
            .onKeyPress(.return, phases: .down) { press in
                guard !press.modifiers.contains(.shift) else { return .ignored }
                submit()
                return .handled
            }
            #endif
    }

    private func submit() {
        guard composer.canSend else { return }
        send(.sendChat)
        text = ""
    }

    private var toolbar: some View {
        HStack(spacing: Tokens.Space.sm) {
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
            Spacer(minLength: Tokens.Space.sm)
            if composer.canRememberAccess {
                Toggle("Remember", isOn: Binding(
                    get: { composer.rememberAccess },
                    set: { send(.setChatRemember(remember: $0)) }
                ))
                .otFont(.caption)
                .help("Keep this access level for new chats")
            }
            Button(action: submit) {
                Label(composer.sendLabel, systemImage: composer.willQueue ? "text.append" : "arrow.up")
                    .otFont(.body, weight: .medium)
            }
            .buttonStyle(.borderedProminent)
            .tint(Tokens.Colors.toneActive)
            .disabled(!composer.canSend)
            .help(composer.sendDisabledReason ?? composer.sendLabel)
        }
        #if os(macOS)
        .menuStyle(.borderlessButton)
        #endif
        .fixedSize(horizontal: false, vertical: true)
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
            Label(
                current?.label ?? "Access",
                systemImage: current?.elevated == true ? "exclamationmark.shield" : "lock.shield"
            )
            .otFont(.body)
            .foregroundStyle(current?.elevated == true ? Tokens.Colors.toneWarning : Tokens.Colors.text)
        }
        .help(current?.description ?? "Access")
        .disabled(!composer.canEdit)
    }

    private var targetsButton: some View {
        let selected = composer.targets.filter(\.selected)
            .sorted { ($0.position ?? .max) < ($1.position ?? .max) }
        let title = switch selected.count {
        case 0: "Choose target"
        case 1: selected[0].label
        default: "\(selected[0].label) +\(selected.count - 1)"
        }
        let missing = selected.isEmpty && composer.targetRequired
        return Button { showTargets.toggle() } label: {
            HStack(spacing: Tokens.Space.xs + 2) {
                Image(systemName: "folder")
                Text(title).lineLimit(1)
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 8, weight: .semibold))
            }
            .otFont(.body)
            .foregroundStyle(missing ? Tokens.Colors.toneWarning : Tokens.Colors.text)
        }
        .buttonStyle(.plain)
        .disabled(!composer.canEdit)
        .help("Where the agent works")
        .popover(isPresented: $showTargets, arrowEdge: .top) {
            TargetsPopover(composer: composer, send: send)
        }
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
            Label(current?.label ?? title, systemImage: icon)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.text)
        }
        .help(title)
    }
}

private struct TargetsPopover: View {
    let composer: ComposerView
    let send: (Intent) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            Text("Targets").otFont(.headline)
            Text("Up to \(composer.maxTargets). The first is where the agent starts.")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            ForEach(composer.targets, id: \.id) { target in
                HStack(alignment: .top, spacing: Tokens.Space.sm) {
                    Toggle(isOn: Binding(
                        get: { target.selected },
                        set: { _ in send(.toggleChatTarget(checkoutId: target.id)) }
                    )) {
                        VStack(alignment: .leading, spacing: 1) {
                            HStack(spacing: Tokens.Space.xs + 2) {
                                Text(target.label).otFont(.body)
                                if target.isPrimaryCheckout {
                                    SoftPill(text: "Main checkout", tone: .neutral)
                                }
                            }
                            Text(target.detail)
                                .otFont(.caption)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            if !target.canToggle, let reason = target.disabledReason {
                                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                            }
                        }
                    }
                    .disabled(!target.canToggle)
                    Spacer(minLength: Tokens.Space.sm)
                    if target.selected, let position = target.position {
                        if position == 1 {
                            if composer.targets.filter(\.selected).count > 1 {
                                SoftPill(text: "Primary", tone: .active)
                            }
                        } else {
                            Button("Make primary") { send(.setChatPrimaryTarget(checkoutId: target.id)) }
                                .buttonStyle(.borderless)
                                .otFont(.caption)
                        }
                    }
                }
            }
        }
        .padding(Tokens.Space.md)
        .frame(minWidth: 300, maxWidth: 380)
    }
}
