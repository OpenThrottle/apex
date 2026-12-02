// The Source control section of Settings (OT plan 9be2c046): the scope bar, then the Version control,
// Source control providers, Pull requests and Host mappings cards. It decides nothing: every value,
// label and enabled state comes from `SourceControlView`, and each control sends a
// `SourceControlInput`. On a phone (`readOnly`) it draws a plain list of the same information.

import SwiftUI

struct SourceControlSettingsSection: View {
    let view: SourceControlView
    let send: (Intent) -> Void

    private func input(_ input: SourceControlInput) { send(.sourceControl(input: input)) }
    private func reset(_ info: SourceControlRowInfo) -> () -> Void { { input(.reset(key: info.key)) } }

    /// Every write control follows this.
    private var locked: Bool { view.readOnly || !view.canChange }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(view.title)
            SettingsScopeBar(prompt: view.scopeLabel, groups: view.scopeGroups) { option in
                input(.scopeChanged(repositoryId: option.repositoryId))
            }
            .disabled(!view.scopeEnabled)
            if let reason = view.disabledReason { muted(reason) }
            if view.busy { muted("Saving…") }
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let message = view.emptyMessage {
                muted(message)
            } else if view.readOnly {
                SourceControlReadOnlyList(view: view)
            } else {
                cards
            }
        }
        .otPadding(.vertical, .xs)
        .frame(maxWidth: .infinity, alignment: .leading)
        .listRowBackground(Color.clear)
        .listRowInsets(EdgeInsets())
    }

    private func muted(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
    }

    @ViewBuilder private var cards: some View {
        SettingsSectionHeading(view.versionControlHeading)
        SettingsCard {
            ForEach(Array(view.versionControl.enumerated()), id: \.offset) { _, row in
                VcsRow(row: row)
            }
        }
        OTHStack(spacing: .sm) {
            SettingsSectionHeading(view.forgesHeading)
            if view.refreshing { ProgressView().controlSize(.small) }
            Button(view.refreshLabel) { input(.refresh) }
                .disabled(!view.canRefresh)
        }
        SettingsCard {
            ForEach(view.forges, id: \.forge) { forge in
                ForgeRow(forge: forge, locked: locked, input: input)
            }
        }
        SettingsSectionHeading(view.pullRequestsHeading)
        SettingsCard {
            SourceControlTextRow(
                view: view.remote, locked: locked,
                onCommit: { input(.remoteCommitted(text: $0)) }, onReset: reset(view.remote.info))
            SourceControlToggleRow(
                view: view.draft, locked: locked,
                onToggle: { input(.draftToggled(on: $0)) }, onReset: reset(view.draft.info))
            SourceControlTextRow(
                view: view.baseBranch, locked: locked,
                onCommit: { input(.baseBranchCommitted(text: $0)) }, onReset: reset(view.baseBranch.info))
            if let kind = view.forgeKind {
                SourceControlRow(info: kind.info, locked: locked, onReset: reset(kind.info)) {
                    Picker(
                        kind.info.label,
                        selection: Binding(
                            get: { kind.selected ?? "" },
                            set: { input(.forgeKindChosen(forge: $0.isEmpty ? nil : $0)) })
                    ) {
                        Text(kind.detectLabel).tag("")
                        ForEach(kind.options, id: \.id) { Text($0.label).tag($0.id) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                }
            }
        }
        HostMappingsCard(view: view.hostMappings, locked: locked, input: input)
    }
}

// MARK: - Rows

/// A row's title, description, error and source line with its control to the right.
private struct SourceControlRow<Control: View>: View {
    let info: SourceControlRowInfo
    let locked: Bool
    var onReset: (() -> Void)?
    @ViewBuilder var control: Control

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .center, spacing: .lg) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(info.label).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                    if !info.description.isEmpty {
                        Text(info.description).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if let error = info.error {
                        Text(error).otFont(.caption).foregroundStyle(Tone.danger.color)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    SourceLine(info: info, onReset: onReset)
                }
                OTSpacer(minLength: .md)
                control
            }
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .lg)
        }
        .disabled(locked || !info.enabled)
        .opacity(locked || !info.enabled ? 0.55 : 1)
    }
}

/// "Inherited from All repositories" and its Reset button.
private struct SourceLine: View {
    let info: SourceControlRowInfo
    var onReset: (() -> Void)?

    var body: some View {
        if info.source != .default || info.canReset {
            OTHStack(spacing: .sm) {
                if !info.sourceLabel.isEmpty {
                    Text(info.sourceLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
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

private struct SourceControlToggleRow: View {
    let view: SourceControlToggleView
    let locked: Bool
    let onToggle: (Bool) -> Void
    var onReset: (() -> Void)?

    var body: some View {
        SourceControlRow(info: view.info, locked: locked, onReset: onReset) {
            Toggle(view.info.label, isOn: Binding(get: { view.on }, set: onToggle))
                .labelsHidden().toggleStyle(.switch)
        }
    }
}

/// A text field that edits a local draft and commits on submit or when focus leaves.
private struct SourceControlTextRow: View {
    let view: SourceControlTextView
    let locked: Bool
    let onCommit: (String) -> Void
    var onReset: (() -> Void)?

    @State private var draft = ""
    @FocusState private var focused: Bool

    private var shown: String { view.rejectedValue ?? view.value }

    var body: some View {
        SourceControlRow(info: view.info, locked: locked, onReset: onReset) {
            TextField(view.info.label, text: $draft, prompt: Text(view.placeholder))
                .labelsHidden()
                .textFieldStyle(.roundedBorder)
                .otFont(.body)
                .frame(width: 240)
                .focused($focused)
                .onSubmit(commit)
                .onChange(of: focused) { _, isFocused in
                    if !isFocused { commit() }
                }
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

// MARK: - Version control

private struct VcsRow: View {
    let row: VcsRowView

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .center, spacing: .md) {
                Image(systemName: "arrow.triangle.branch")
                    .frame(width: 24)
                    .foregroundStyle(Tokens.Colors.textMuted)
                Text(row.name).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                if row.comingSoon {
                    SoftPill(text: row.detail, tone: .neutral)
                } else if row.available {
                    Text(row.detail).otFont(.caption, design: .monospaced)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                OTSpacer(minLength: .md)
                if row.comingSoon {
                    EmptyView()
                } else {
                    Text(row.available ? "Available" : row.detail)
                        .otFont(.caption).foregroundStyle(row.tone.color)
                }
            }
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .lg)
            .opacity(row.comingSoon ? 0.55 : 1)
        }
        .allowsHitTesting(!row.comingSoon)
    }
}

// MARK: - Forges

private func forgeSymbol(_ forge: String) -> String {
    switch forge {
    case "github": "chevron.left.forwardslash.chevron.right"
    case "gitlab": "shippingbox"
    case "bitbucket": "tray.full"
    case "forgejo": "hammer"
    default: "cloud"
    }
}

private struct ForgeRow: View {
    let forge: ForgeRowView
    let locked: Bool
    let input: (SourceControlInput) -> Void
    @State private var expanded = false

    private var status: String {
        if let reason = forge.reason { return reason }
        return forge.statusLabel
    }

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .center, spacing: .md) {
                Button { expanded.toggle() } label: {
                    Image(systemName: "chevron.right")
                        .font(.system(size: Tokens.FontSize.caption, weight: .semibold))
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .frame(width: 16)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(forge.name) details")
                .accessibilityValue(expanded ? "Expanded" : "Collapsed")
                Image(systemName: forgeSymbol(forge.forge))
                    .frame(width: 24)
                    .foregroundStyle(Tokens.Colors.text)
                OTVStack(alignment: .leading, spacing: .xxs) {
                    OTHStack(spacing: .sm) {
                        Text(forge.name).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                        if let cli = forge.cliLabel {
                            Text(cli).otFont(.caption, design: .monospaced)
                                .foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                    OTHStack(spacing: .sm) {
                        StatusDot(tone: forge.tone)
                        Text(status).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                OTSpacer(minLength: .md)
                Toggle(
                    forge.name,
                    isOn: Binding(
                        get: { forge.enabled.on },
                        set: { input(.forgeToggled(forge: forge.forge, on: $0)) })
                )
                .labelsHidden().toggleStyle(.switch)
                .disabled(locked || !forge.enabled.info.enabled)
            }
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .lg)
            .contentShape(Rectangle())
            .onTapGesture { expanded.toggle() }
            if expanded { details }
        }
    }

    @ViewBuilder private var details: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            if !forge.enabled.info.description.isEmpty {
                Text(forge.enabled.info.description).otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
            if let account = forge.account, forge.reason != nil {
                Text("Signed in as \(account)").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let error = forge.enabled.info.error {
                Text(error).otFont(.caption).foregroundStyle(Tone.danger.color)
            }
            SourceLine(
                info: forge.enabled.info,
                onReset: locked ? nil : { input(.reset(key: forge.enabled.info.key)) })
            if let credential = forge.credential {
                CredentialEditor(forge: forge.forge, view: credential, locked: locked, input: input)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .otPadding(.bottom, .md)
        .otPadding(.horizontal, .lg)
        .otPadding(.leading, points: Tokens.Space.lg)
    }
}

private struct CredentialEditor: View {
    let forge: String
    let view: ForgeCredentialView
    let locked: Bool
    let input: (SourceControlInput) -> Void
    @State private var username = ""
    @State private var token = ""

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text(view.title).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            Text(view.help).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            if view.isSet, let hint = view.hint {
                Text(hint).otFont(.caption, design: .monospaced).foregroundStyle(Tokens.Colors.textMuted)
            }
            TextField(view.usernameLabel, text: $username)
                .textFieldStyle(.roundedBorder).frame(maxWidth: 320)
            SecureField(view.tokenLabel, text: $token)
                .textFieldStyle(.roundedBorder).frame(maxWidth: 320)
            OTHStack(spacing: .sm) {
                Button(view.saveLabel) {
                    input(.credentialSubmitted(
                        credential: SourceControlCredential(forge: forge, username: username, token: token)))
                    token = ""
                }
                .disabled(username.isEmpty || token.isEmpty)
                Button(view.clearLabel, role: .destructive) { input(.credentialCleared(forge: forge)) }
                    .disabled(!view.canClear)
                if view.busy { ProgressView().controlSize(.small) }
            }
            if let error = view.error {
                Text(error).otFont(.caption).foregroundStyle(Tone.danger.color)
            }
        }
        .disabled(locked || !view.canEdit)
    }
}

// MARK: - Host mappings

private struct HostMappingsCard: View {
    let view: HostMappingsView
    let locked: Bool
    let input: (SourceControlInput) -> Void
    @State private var host = ""
    @State private var forge = ""

    var body: some View {
        SettingsSectionHeading(view.info.label)
        SettingsCard {
            if view.rows.isEmpty {
                VStack(spacing: 0) {
                    Divider().overlay(Tokens.Colors.border)
                    Text(view.emptyMessage).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .otPadding(.vertical, .md).otPadding(.horizontal, .lg)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            ForEach(view.rows, id: \.host) { row in
                VStack(spacing: 0) {
                    Divider().overlay(Tokens.Colors.border)
                    OTHStack(spacing: .md) {
                        Text(row.host).otFont(.body, design: .monospaced).foregroundStyle(Tokens.Colors.text)
                        Image(systemName: "arrow.right").foregroundStyle(Tokens.Colors.textMuted)
                        Text(row.forgeLabel).otFont(.body).foregroundStyle(Tokens.Colors.text)
                        OTSpacer(minLength: .md)
                        Button(view.removeLabel, role: .destructive) {
                            input(.hostMappingRemoved(host: row.host))
                        }
                        .buttonStyle(.borderless)
                        .disabled(locked)
                    }
                    .otPadding(.vertical, .md).otPadding(.horizontal, .lg)
                }
            }
            VStack(spacing: 0) {
                Divider().overlay(Tokens.Colors.border)
                OTHStack(spacing: .md) {
                    TextField("git.example.com", text: $host)
                        .textFieldStyle(.roundedBorder)
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        #endif
                    Picker("Forge", selection: $forge) {
                        Text("Choose…").tag("")
                        ForEach(view.options, id: \.id) { Text($0.label).tag($0.id) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                    Button(view.addLabel) {
                        input(.hostMappingAdded(host: host.trimmingCharacters(in: .whitespaces), forge: forge))
                        host = ""
                        forge = ""
                    }
                    .disabled(host.trimmingCharacters(in: .whitespaces).isEmpty || forge.isEmpty)
                }
                .otPadding(.vertical, .md).otPadding(.horizontal, .lg)
            }
            .disabled(locked || !view.info.enabled)
        }
        if let error = view.info.error {
            Text(error).otFont(.caption).foregroundStyle(Tone.danger.color)
        }
    }
}

// MARK: - Read-only (phone)

/// The same information as plain rows: no switches, fields or buttons.
private struct SourceControlReadOnlyList: View {
    let view: SourceControlView

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(view.versionControlHeading)
            SettingsCard {
                ForEach(Array(view.versionControl.enumerated()), id: \.offset) { _, row in
                    line(row.name, row.comingSoon || !row.available ? row.detail : "\(row.detail) · Available")
                }
            }
            SettingsSectionHeading(view.forgesHeading)
            SettingsCard {
                ForEach(view.forges, id: \.forge) { forge in
                    line(
                        forge.name,
                        [forge.cliLabel, forge.reason ?? forge.statusLabel,
                         forge.enabled.on ? "On" : "Off"].compactMap { $0 }.joined(separator: " · "))
                }
            }
            SettingsSectionHeading(view.pullRequestsHeading)
            SettingsCard {
                line(view.remote.info.label, view.remote.value.isEmpty ? view.remote.placeholder : view.remote.value)
                line(view.draft.info.label, view.draft.on ? "On" : "Off")
                line(
                    view.baseBranch.info.label,
                    view.baseBranch.value.isEmpty ? view.baseBranch.placeholder : view.baseBranch.value)
                if let kind = view.forgeKind {
                    line(kind.info.label, kind.options.first { $0.id == kind.selected }?.label ?? kind.detectLabel)
                }
            }
            SettingsSectionHeading(view.hostMappings.info.label)
            SettingsCard {
                if view.hostMappings.rows.isEmpty {
                    line(view.hostMappings.info.label, view.hostMappings.emptyMessage)
                }
                ForEach(view.hostMappings.rows, id: \.host) { line($0.host, $0.forgeLabel) }
            }
        }
    }

    private func line(_ title: String, _ value: String) -> some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .top, spacing: .lg) {
                Text(title).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                OTSpacer(minLength: .md)
                Text(value).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .multilineTextAlignment(.trailing)
            }
            .otPadding(.vertical, .md).otPadding(.horizontal, .lg)
        }
    }
}
