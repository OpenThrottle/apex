// The MCP servers section of Settings (OT plan c95247a4) and the block on a repository's screen.
// It decides nothing: every word, flag and hint comes from `McpSettingsView` and
// `McpRepositoryView`, and each control sends a `McpInput`. A box that has not been sent yet keeps
// its text here; a secret box empties itself the moment it is sent, and a saved value never comes
// back to the screen, only its masked hint does.
//
// A phone shows the servers read-only (ADR-16): no switches, Manage, Add or secret boxes, and it
// never starts an OAuth sign-in. On the Mac, "Sign in" asks the daemon for the URL; the view hands
// it over once in `openUrl`, opened here in the default browser when its id changes. The daemon
// finishes the sign-in itself, and the row turns "Connected" from its change event.

import SwiftUI

/// Whether this build can change MCP servers: the Mac can, a phone cannot.
private let mcpReadOnly: Bool = {
    #if os(iOS)
    true
    #else
    false
    #endif
}()

struct McpServersSettingsSection: View {
    let view: McpSettingsView
    let send: (Intent) -> Void
    @Environment(\.openURL) private var openURL

    private func mcp(_ input: McpInput) { send(.mcp(input: input)) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            muted(view.intro)
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let notice = view.notice { muted(notice) }
            if let reason = view.disabledReason, view.loaded { muted(reason) }
            if let message = view.emptyMessage {
                muted(message)
            } else {
                SettingsSectionHeading(view.serversHeading)
                SettingsCard {
                    ForEach(view.servers, id: \.id) { server in
                        McpServerRow(server: server, mcp: mcp)
                        if server.selected, let manage = view.manage, !mcpReadOnly {
                            McpManagePanel(view: manage, mcp: mcp).id(manage.instanceId)
                        }
                    }
                }
                if !mcpReadOnly {
                    if let connect = view.connect {
                        McpConnectFormView(view: connect, mcp: mcp)
                            .id(connect.presetKey ?? "custom")
                    } else {
                        SettingsSectionHeading(view.addHeading)
                        SettingsCard {
                            ForEach(view.presets, id: \.name) { preset in
                                McpPresetRow(preset: preset, mcp: mcp)
                            }
                        }
                    }
                }
            }
            SkillsSettingsBlock(view: view.skills) { send(.mcp(input: .skills($0))) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .id(view.anchor)
        .onChange(of: view.openUrl?.id) { _, _ in
            guard !mcpReadOnly, let open = view.openUrl, let url = URL(string: open.url) else {
                return
            }
            openURL(url)
        }
    }

    private func muted(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The MCP block of a repository's screen: every server with the same override control as the
/// manage panel. Draws nothing until the servers have arrived.
struct McpRepositoryBlock: View {
    let view: McpRepositoryView
    let send: (Intent) -> Void

    var body: some View {
        if view.loaded || view.error != nil {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(view.heading).otFont(.headline).foregroundStyle(Tokens.Colors.text)
                    .accessibilityAddTraits(.isHeader)
                    .frame(maxWidth: .infinity, alignment: .leading)
                muted(view.note)
                if let error = view.error { Banner(text: error, tone: .danger) }
                if let reason = view.disabledReason { muted(reason) }
                if !mcpReadOnly {
                    McpImportBlock(view: view.import) { send(.mcp(input: .import($0))) }
                }
                if let message = view.emptyMessage { muted(message) }
                if !view.rows.isEmpty {
                    SettingsCard {
                        ForEach(view.rows, id: \.instanceId) { row in
                            McpOverrideRow(row: row) { enabled in
                                send(.mcp(input: .setRepository(
                                    instanceId: row.instanceId, repositoryId: row.repositoryId,
                                    enabled: enabled
                                )))
                            }
                            if let transport = row.transport, !mcpReadOnly {
                                McpTransportOverrideRow(transport: transport) { text in
                                    send(.mcp(input: .setRepositoryTransport(
                                        instanceId: row.instanceId, repositoryId: row.repositoryId,
                                        text: text
                                    )))
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func muted(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// "Import from .mcp.json" (OT plan 01a23052): the action while closed, the list of the
/// repository's own servers while open. The Mac only: a phone never imports (ADR-16).
private struct McpImportBlock: View {
    let view: McpImportView
    let send: (McpImportInput) -> Void

    var body: some View {
        if view.available || view.notice != nil || view.error != nil {
            OTVStack(alignment: .leading, spacing: .sm) {
                if let notice = view.notice { Banner(text: notice, tone: .success) }
                if let error = view.error { Banner(text: error, tone: .danger) }
                SettingsCard {
                    McpRow {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            OTHStack(spacing: .sm) {
                                mcpTitle("Servers this repository configures")
                                if let badge = view.changedBadge {
                                    SoftPill(text: badge, tone: .warning)
                                }
                            }
                            if let summary = view.summary { mcpDesc(summary) }
                        }
                    } trailing: {
                        if view.open {
                            Button("Cancel") { send(.close) }.buttonStyle(.bordered)
                        } else {
                            Button(view.actionLabel) {
                                send(.open(repositoryId: view.repositoryId))
                            }
                            .buttonStyle(.bordered)
                            .disabled(!view.available)
                        }
                    }
                    if view.open {
                        ForEach(view.rows, id: \.rowId) { row in
                            McpImportRow(row: row, send: send)
                        }
                        ForEach(view.problems, id: \.self) { problem in
                            McpRow { Text(problem).otFont(.caption).foregroundStyle(Tone.warning.color) }
                        }
                        McpRow {
                            mcpDesc(
                                "Each server is turned on for this repository only. Secrets move into the Keychain."
                            )
                        } trailing: {
                            Button(view.importing ? "Importing…" : view.importLabel) { send(.import) }
                                .buttonStyle(.borderedProminent)
                                .disabled(!view.canImport)
                        }
                    }
                }
            }
        }
    }
}

/// One server of the import list: a checkbox, what it runs, its secrets by hint, and a rename box
/// when its name is taken.
private struct McpImportRow: View {
    let row: McpImportRowView
    let send: (McpImportInput) -> Void

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    Toggle(
                        isOn: Binding(
                            get: { row.picked },
                            set: { send(.pick(rowId: row.rowId, picked: $0)) }
                        )
                    ) { mcpTitle(row.title) }
                    #if os(macOS)
                    .toggleStyle(.checkbox)
                    #endif
                    if let existing = row.existing { SoftPill(text: existing, tone: .neutral) }
                }
                Text(row.transport).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                ForEach(row.secrets, id: \.self) { secret in
                    Text(secret).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                }
                if let note = row.envNote { mcpDesc(note) }
                ForEach(row.warnings, id: \.self) { warning in
                    Text(warning).otFont(.caption).foregroundStyle(Tone.warning.color)
                }
                if let error = row.rename?.error { mcpError(error) }
            }
        } trailing: {
            if let rename = row.rename {
                TextField(
                    "Import \(row.key) as",
                    text: Binding(
                        get: { rename.text },
                        set: { send(.rename(rowId: row.rowId, name: $0)) }
                    ),
                    prompt: Text(rename.placeholder)
                )
                .otField()
                .autocorrectionDisabled()
                .frame(maxWidth: 270)
            }
        }
    }
}

// MARK: - Shared pieces

/// A hairlined row in a settings card: text on the left, controls on the right.
private struct McpRow<Leading: View, Trailing: View>: View {
    @ViewBuilder var leading: Leading
    @ViewBuilder var trailing: Trailing

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            layout
                .otPadding(.vertical, .md)
                .otPadding(.horizontal, .lg)
        }
    }

    @ViewBuilder private var layout: some View {
        #if os(macOS)
        OTHStack(alignment: .center, spacing: .lg) {
            leading.frame(maxWidth: .infinity, alignment: .leading)
            trailing
        }
        #else
        ViewThatFits(in: .horizontal) {
            OTHStack(alignment: .center, spacing: .lg) {
                leading.frame(maxWidth: .infinity, alignment: .leading)
                trailing
            }
            OTVStack(alignment: .leading, spacing: .sm) {
                leading
                trailing
            }
        }
        #endif
    }
}

private extension McpRow where Trailing == EmptyView {
    init(@ViewBuilder leading: () -> Leading) {
        self.init(leading: leading, trailing: { EmptyView() })
    }
}

private struct McpBadges: View {
    let badges: [McpBadgeView]

    var body: some View {
        ForEach(badges, id: \.label) { SoftPill(text: $0.label, tone: $0.tone) }
    }
}

private struct McpDocsLink: View {
    let url: String?

    var body: some View {
        if let url, let destination = URL(string: url) {
            Link("Docs", destination: destination).otFont(.caption)
        }
    }
}

private func mcpDesc(_ text: String) -> some View {
    Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        .fixedSize(horizontal: false, vertical: true)
}

private func mcpTitle(_ text: String) -> some View {
    Text(text).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
}

private func mcpError(_ text: String) -> some View {
    Text(text).otFont(.caption).foregroundStyle(Tone.danger.color)
        .fixedSize(horizontal: false, vertical: true)
}

// MARK: - Servers and catalog

/// One configured server: name, kind, how it is reached, badges, the switch and "Manage".
private struct McpServerRow: View {
    let server: McpServerRowView
    let mcp: (McpInput) -> Void

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle(server.name)
                    SoftPill(text: server.kindLabel, tone: server.builtin ? .active : .neutral)
                    McpBadges(badges: server.badges)
                    if let signIn = server.signIn {
                        SoftPill(text: signIn.label, tone: signIn.tone)
                    }
                }
                Text(server.transport).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
                if server.needsSecret != nil || server.overridesLabel != nil {
                    OTHStack(spacing: .md) {
                        if let text = server.needsSecret {
                            Text(text).otFont(.caption).foregroundStyle(Tone.warning.color)
                        }
                        if let text = server.overridesLabel {
                            Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                }
            }
        } trailing: {
            OTHStack(spacing: .md) {
                Text(server.statusLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                if !mcpReadOnly {
                    Toggle(
                        "\(server.name) on for all repositories",
                        isOn: Binding(
                            get: { server.enabled },
                            set: { mcp(.setGlobal(instanceId: server.id, enabled: $0)) }
                        )
                    )
                    .labelsHidden()
                    .toggleStyle(.switch)
                    .disabled(!server.canToggle)
                    .help(server.toggleDisabledReason ?? "")
                    Button(server.selected ? "Close" : "Manage") {
                        mcp(server.selected ? .closeManage : .openManage(instanceId: server.id))
                    }
                    .buttonStyle(.bordered)
                }
            }
        }
    }
}

/// A catalog entry (or "Custom server") with its "Add" button.
private struct McpPresetRow: View {
    let preset: McpPresetView
    let mcp: (McpInput) -> Void

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle(preset.name)
                    McpBadges(badges: preset.badges)
                }
                mcpDesc(preset.description)
                if !preset.authLabels.isEmpty || preset.docsUrl != nil {
                    OTHStack(spacing: .md) {
                        ForEach(preset.authLabels, id: \.self) { label in
                            Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        McpDocsLink(url: preset.docsUrl)
                    }
                }
            }
        } trailing: {
            Button("Add") { mcp(.openConnect(presetKey: preset.key)) }
                .buttonStyle(.bordered)
                .disabled(!preset.canAdd)
                .help(preset.addDisabledReason ?? "")
        }
    }
}

// MARK: - Connect form

private struct McpEntryDraft: Identifiable {
    let id = UUID()
    var key = ""
    var value = ""
    var secret = false
}

/// The connect form: a name, then the preset's secrets or a custom server's transport.
private struct McpConnectFormView: View {
    let view: McpConnectView
    let mcp: (McpInput) -> Void

    @State private var name = ""
    @State private var kind: McpTransportKind = .http
    @State private var command = ""
    @State private var args = ""
    @State private var url = ""
    @State private var entries: [McpEntryDraft] = []
    @State private var secrets: [String] = []
    @State private var oauth = false
    @State private var scopeIndex = 0

    private var custom: Bool { view.presetKey == nil }
    private var http: Bool { kind == .http }
    /// OAuth is a choice for a preset that offers it, and for a custom server with a URL.
    private var showOAuthChoice: Bool { view.oauthOffered && !view.oauthOnly && (!custom || http) }
    private var signsIn: Bool { view.oauthOnly || (showOAuthChoice && oauth) }
    private var entryWord: String { http ? "header" : "variable" }
    private var problem: String? {
        name.trimmingCharacters(in: .whitespaces).isEmpty
            ? nil : mcpNameProblem(name: name, taken: view.takenNames)
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(view.title)
            SettingsCard {
                McpRow {
                    OTVStack(alignment: .leading, spacing: .xs) {
                        mcpDesc(view.description)
                        OTHStack(spacing: .md) {
                            ForEach(view.authLabels, id: \.self) { label in
                                Text(label).otFont(.caption)
                                    .foregroundStyle(Tokens.Colors.textMuted)
                            }
                            McpBadges(badges: view.badges)
                            McpDocsLink(url: view.docsUrl)
                        }
                        if let transport = view.transport {
                            Text("Connects to \(transport)").otFont(.mono)
                                .foregroundStyle(Tokens.Colors.textMuted)
                        }
                        if let notes = view.notes { mcpDesc(notes) }
                    }
                }
                field(
                    "Name", "Lower-case letters, digits and hyphens. Its tools appear as mcp__name__tool.",
                    error: problem
                ) {
                    TextField("Name", text: $name, prompt: Text(view.defaultName))
                        .otField()
                        .autocorrectionDisabled()
                }
                if view.scopeOptions.count > 1 {
                    McpRow {
                        mcpTitle(view.scopeLabel)
                    } trailing: {
                        Picker(view.scopeLabel, selection: $scopeIndex) {
                            ForEach(Array(view.scopeOptions.enumerated()), id: \.offset) { index, option in
                                Text(option.label).tag(index)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .fixedSize()
                    }
                }
                if custom { customFields }
                if showOAuthChoice {
                    McpRow {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            mcpTitle(view.oauthLabel)
                            if let note = view.oauthNote { mcpDesc(note) }
                        }
                    } trailing: {
                        Toggle(view.oauthLabel, isOn: $oauth).labelsHidden().toggleStyle(.switch)
                    }
                } else if view.oauthOnly, let note = view.oauthNote {
                    McpRow {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            mcpTitle(view.oauthLabel)
                            mcpDesc(note)
                        }
                    }
                }
                ForEach(
                    Array((signsIn ? [] : view.secretFields).enumerated()), id: \.element.field
                ) { index, field in
                    McpRow {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            mcpTitle(field.label)
                            if let note = field.note { mcpDesc(note) }
                            mcpDesc("Optional now: you can save it later from Manage.")
                        }
                    } trailing: {
                        SecureField(
                            field.label,
                            text: Binding(
                                get: { index < secrets.count ? secrets[index] : "" },
                                set: { if index < secrets.count { secrets[index] = $0 } }
                            ),
                            prompt: Text("Paste the value")
                        )
                        .otField()
                        .frame(maxWidth: 270)
                    }
                }
                if let error = view.error {
                    McpRow { mcpError(error) }
                }
                McpRow {
                    if let reason = view.submitDisabledReason { mcpDesc(reason) }
                } trailing: {
                    OTHStack(spacing: .sm) {
                        Button("Cancel") { mcp(.closeConnect) }.buttonStyle(.bordered)
                        Button(view.submitLabel, action: submit)
                            .buttonStyle(.borderedProminent)
                            .disabled(!view.canSubmit || problem != nil)
                    }
                }
            }
        }
        .onAppear {
            secrets = Array(repeating: "", count: view.secretFields.count)
            oauth = view.oauthDefault
        }
    }

    @ViewBuilder private var customFields: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                mcpTitle("How it connects")
                mcpDesc("A URL is a remote server. A command runs on this Mac.")
            }
        } trailing: {
            Picker("Transport", selection: $kind) {
                Text("URL").tag(McpTransportKind.http)
                Text("Command").tag(McpTransportKind.stdio)
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .fixedSize()
            .onChange(of: kind) { _, _ in entries = [] }
        }
        if http {
            field("URL", "An http or https address that speaks MCP.") {
                TextField("URL", text: $url, prompt: Text("https://example.com/mcp"))
                    .otField().autocorrectionDisabled()
            }
        } else {
            field("Command", "The program to run, such as npx or uvx.") {
                TextField("Command", text: $command, prompt: Text("npx"))
                    .otField().autocorrectionDisabled()
            }
            field("Arguments", "Separated by spaces.") {
                TextField("Arguments", text: $args, prompt: Text("-y @example/server"))
                    .otField().autocorrectionDisabled()
            }
        }
        ForEach($entries) { $entry in
            McpRow {
                OTVStack(alignment: .leading, spacing: .sm) {
                    TextField(
                        "Name of \(entryWord)", text: $entry.key,
                        prompt: Text(http ? "Authorization" : "API_KEY")
                    )
                    .otField().autocorrectionDisabled()
                    if entry.secret {
                        SecureField(
                            "Value of \(entryWord)", text: $entry.value,
                            prompt: Text("Value, saved in the Keychain")
                        )
                        .otField()
                    } else {
                        TextField("Value of \(entryWord)", text: $entry.value, prompt: Text("Value"))
                            .otField().autocorrectionDisabled()
                    }
                }
            } trailing: {
                OTHStack(spacing: .md) {
                    Toggle("Secret", isOn: $entry.secret)
                    Button("Remove") { entries.removeAll { $0.id == entry.id } }
                        .buttonStyle(.bordered)
                }
            }
        }
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                mcpDesc(http ? "Headers sent with every request." : "Environment variables the command runs with.")
                if let hint = view.referenceHint { mcpDesc(hint) }
            }
        } trailing: {
            Button(http ? "Add header" : "Add variable") { entries.append(McpEntryDraft()) }
                .buttonStyle(.bordered)
        }
    }

    private func field<Control: View>(
        _ title: String, _ description: String, error: String? = nil,
        @ViewBuilder control: () -> Control
    ) -> some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                mcpTitle(title)
                mcpDesc(description)
                if let error { mcpError(error) }
            }
        } trailing: {
            control().frame(maxWidth: 270)
        }
    }

    private func submit() {
        mcp(.connect(form: McpConnectForm(
            presetKey: view.presetKey,
            name: name,
            kind: kind,
            command: command,
            args: args,
            url: url,
            entries: entries.map { McpEntryForm(key: $0.key, value: $0.value, secret: $0.secret) },
            secrets: zip(view.secretFields, secrets).map {
                McpSecretEntry(field: $0.field, value: $1)
            },
            oauth: signsIn,
            repositoryId: view.scopeOptions.indices.contains(scopeIndex)
                ? view.scopeOptions[scopeIndex].repositoryId : nil
        )))
        // The values are sent: the boxes empty at once.
        secrets = Array(repeating: "", count: view.secretFields.count)
        for index in entries.indices where entries[index].secret { entries[index].value = "" }
    }
}

// MARK: - Manage panel

/// The manage panel of one server.
private struct McpManagePanel: View {
    let view: McpManageView
    let mcp: (McpInput) -> Void

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle("Manage \(view.name)")
                    McpBadges(badges: view.badges)
                    McpDocsLink(url: view.docsUrl)
                }
                Text(view.transport).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                if let notes = view.notes { mcpDesc(notes) }
                if let error = view.error { mcpError(error) }
            }
        }
        McpRow {
            mcpTitle(view.globalLabel)
        } trailing: {
            Toggle(
                view.globalLabel,
                isOn: Binding(
                    get: { view.enabled },
                    set: { mcp(.setGlobal(instanceId: view.instanceId, enabled: $0)) }
                )
            )
            .labelsHidden()
            .toggleStyle(.switch)
            .disabled(!view.canToggle)
            .help(view.toggleDisabledReason ?? "")
        }
        if let oauth = view.oauth {
            McpOAuthBlock(instanceId: view.instanceId, view: oauth, mcp: mcp)
        }
        if let note = view.secretsNote { McpRow { mcpDesc(note) } }
        ForEach(view.secrets, id: \.field) { secret in
            McpSecretRow(instanceId: view.instanceId, secret: secret, mcp: mcp)
        }
        McpToolsEditor(instanceId: view.instanceId, tools: view.tools, mcp: mcp)
        McpRow {
            (Text(view.overridesHeading).fontWeight(.semibold) + Text(" \(view.overridesNote)"))
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
        if view.overrides.isEmpty { McpRow { mcpDesc("No repositories yet.") } }
        ForEach(view.overrides, id: \.repositoryId) { row in
            McpOverrideRow(row: row) { enabled in
                mcp(.setRepository(
                    instanceId: row.instanceId, repositoryId: row.repositoryId, enabled: enabled
                ))
            }
        }
        McpRow {
            if let prompt = view.removePrompt {
                mcpTitle(prompt)
            } else if let reason = view.removeDisabledReason {
                mcpDesc(reason)
            }
        } trailing: {
            if view.removePrompt != nil {
                OTHStack(spacing: .sm) {
                    Button("Remove", role: .destructive) {
                        mcp(.removeConfirmed(instanceId: view.instanceId))
                    }
                    .buttonStyle(.borderedProminent).tint(Tone.danger.color)
                    Button("Cancel") { mcp(.removeCancelled) }.buttonStyle(.bordered)
                }
            } else if !view.builtin {
                Button("Remove server", role: .destructive) {
                    mcp(.removeAsked(instanceId: view.instanceId))
                }
                .buttonStyle(.bordered)
                .disabled(!view.canRemove)
            }
        }
    }
}

/// An OAuth server's sign-in: its state, "Sign in" (the daemon returns the URL, which the section
/// opens in the browser), "Sign out", and the user's own client, its secret write-only.
private struct McpOAuthBlock: View {
    let instanceId: String
    let view: McpOAuthView
    let mcp: (McpInput) -> Void
    @State private var clientId: String
    @State private var clientSecret = ""

    init(instanceId: String, view: McpOAuthView, mcp: @escaping (McpInput) -> Void) {
        self.instanceId = instanceId
        self.view = view
        self.mcp = mcp
        _clientId = State(initialValue: view.clientId)
    }

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle("Sign-in")
                    SoftPill(text: view.statusLabel, tone: view.tone)
                }
                if let detail = view.detail { mcpDesc(detail) }
                if let waiting = view.waitingUrl, let url = URL(string: waiting) {
                    Link("Open the sign-in page again", destination: url).otFont(.caption)
                }
                if let reason = view.signInDisabledReason { mcpDesc(reason) }
                if let error = view.error { mcpError(error) }
            }
        } trailing: {
            OTHStack(spacing: .sm) {
                if view.canSignOut {
                    Button("Sign out") { mcp(.signOut(instanceId: instanceId)) }
                        .buttonStyle(.bordered)
                }
                Button(view.signInLabel) { mcp(.signIn(instanceId: instanceId)) }
                    .buttonStyle(.borderedProminent)
                    .disabled(!view.canSignIn)
                    .help(view.signInDisabledReason ?? "")
            }
        }
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle(view.needsOwnClient ? "Your OAuth client" : "Your own OAuth client")
                    if let hint = view.clientSecretHint {
                        Text(hint).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                mcpDesc(view.clientNote)
            }
        } trailing: {
            OTVStack(alignment: .trailing, spacing: .sm) {
                TextField("Client ID", text: $clientId, prompt: Text("Client ID"))
                    .otField().autocorrectionDisabled()
                    .frame(maxWidth: 220)
                SecureField(
                    "Client secret", text: $clientSecret,
                    prompt: Text(view.clientSecretHint == nil
                        ? "Client secret (if it has one)" : "New client secret")
                )
                .otField()
                .frame(maxWidth: 220)
                Button("Save client", action: saveClient)
                    .buttonStyle(.bordered)
            }
            .disabled(!view.canSaveClient)
        }
        .onChange(of: view.clientId) { _, id in clientId = id }
    }

    private func saveClient() {
        mcp(.saveOAuthClient(
            instanceId: instanceId,
            client: McpOAuthClientEntry(clientId: clientId, clientSecret: clientSecret)
        ))
        clientSecret = ""
    }
}

/// A write-only secret: the masked hint (or "Not set"), and a box for a new value. The box is
/// never filled in, and empties the moment the value is sent.
private struct McpSecretRow: View {
    let instanceId: String
    let secret: McpSecretRowView
    let mcp: (McpInput) -> Void
    @State private var draft = ""

    private var empty: Bool { draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle(secret.label)
                    Text(secret.status).otFont(.mono)
                        .foregroundStyle(secret.saved ? Tokens.Colors.textMuted : Tone.warning.color)
                }
                if let note = secret.note { mcpDesc(note) }
                if let error = secret.error { mcpError(error) }
            }
        } trailing: {
            OTHStack(spacing: .sm) {
                SecureField(
                    "New value for \(secret.label)", text: $draft,
                    prompt: Text(secret.saved ? "Paste a new value" : "Paste the value")
                )
                .otField()
                .frame(maxWidth: 220)
                .disabled(!secret.canSave)
                .onSubmit(save)
                Button("Save", action: save)
                    .buttonStyle(.bordered)
                    .disabled(!secret.canSave || empty)
            }
        }
    }

    private func save() {
        guard !empty else { return }
        mcp(.saveSecret(
            instanceId: instanceId, secret: McpSecretEntry(field: secret.field, value: draft)
        ))
        draft = ""
    }
}

/// The allowed-tools editor: empty is every tool, else one name per line.
private struct McpToolsEditor: View {
    let instanceId: String
    let tools: McpToolsView
    let mcp: (McpInput) -> Void
    @State private var draft: String
    private let scale = OTScale()

    init(instanceId: String, tools: McpToolsView, mcp: @escaping (McpInput) -> Void) {
        self.instanceId = instanceId
        self.tools = tools
        self.mcp = mcp
        _draft = State(initialValue: tools.text)
    }

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle("Allowed tools")
                    Text(tools.summary).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                mcpDesc(tools.help)
                if let error = tools.error { mcpError(error) }
            }
        } trailing: {
            OTHStack(alignment: .top, spacing: .sm) {
                TextEditor(text: $draft)
                    .otFont(.mono)
                    .scrollContentBackground(.hidden)
                    .otField()
                    .frame(width: 220, height: scale(64))
                    .disabled(!tools.canSave)
                    .accessibilityLabel("Allowed tools")
                Button("Save") { mcp(.saveAllowedTools(instanceId: instanceId, tools: draft)) }
                    .buttonStyle(.bordered)
                    .disabled(!tools.canSave || draft == tools.text)
            }
        }
        .onChange(of: tools.text) { _, text in draft = text }
    }
}

/// One tri-state row: the name, whether it is on now and where that comes from, and the menu.
private struct McpOverrideRow: View {
    let row: McpOverrideRowView
    let onChoose: (Bool?) -> Void

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    mcpTitle(row.name)
                    if let detail = row.detail { SoftPill(text: detail, tone: .neutral) }
                    McpBadges(badges: row.badges)
                }
                (Text(row.statusLabel)
                    .foregroundColor(row.effectiveOn ? Tone.success.color : Tokens.Colors.textMuted)
                    + Text(" · \(row.sourceLabel)").foregroundColor(Tokens.Colors.textMuted))
                    .otFont(.caption)
            }
        } trailing: {
            if mcpReadOnly {
                Text(row.options.first(where: \.selected)?.label ?? "")
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Picker(
                    "\(row.name): inherit, on or off",
                    selection: Binding(
                        get: { row.options.firstIndex(where: \.selected) ?? 0 },
                        set: { index in
                            if row.options.indices.contains(index) {
                                onChoose(row.options[index].enabled)
                            }
                        }
                    )
                ) {
                    ForEach(Array(row.options.enumerated()), id: \.offset) { index, option in
                        Text(option.label).tag(index)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .fixedSize()
                .disabled(!row.canChange)
            }
        }
    }
}


/// The per-repository transport override under an override row: a collapsed disclosure holding the
/// URL or command text. The box keeps unsent text; it follows `text` when the daemon changes it.
private struct McpTransportOverrideRow: View {
    let transport: McpTransportOverrideView
    let send: (String?) -> Void

    @State private var draft = ""
    @State private var open = false

    var body: some View {
        McpRow {
            DisclosureGroup(isExpanded: $open) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    OTHStack(spacing: .md) {
                        TextField(transport.label, text: $draft, prompt: Text(transport.placeholder))
                            .otField().autocorrectionDisabled()
                            .disabled(!transport.canChange)
                        Button(transport.saveLabel) { send(draft) }
                            .buttonStyle(.bordered)
                            .disabled(!transport.canChange || draft == transport.text)
                        if transport.overridden {
                            Button(transport.resetLabel) { send(nil) }
                                .buttonStyle(.bordered)
                                .disabled(!transport.canChange)
                        }
                    }
                    mcpDesc(transport.statusLabel)
                    mcpDesc(transport.help)
                }
                .otPadding(.top, .xs)
            } label: {
                mcpTitle(transport.label)
            }
        }
        .onAppear { draft = transport.text }
        .onChange(of: transport.text) { _, text in draft = text }
    }
}

// MARK: - Skills

/// The hidden-skills section of the MCP & Skills settings page.
private struct SkillsSettingsBlock: View {
    let view: SkillsView
    let send: (SkillsInput) -> Void

    @State private var name = ""

    private var trimmed: String { name.trimmingCharacters(in: .whitespaces) }
    private var problem: String? { trimmed.isEmpty ? nil : skillNameProblem(name: trimmed) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(view.heading)
            mcpDesc(view.intro)
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let reason = view.disabledReason { mcpDesc(reason) }
            SettingsCard {
                if let message = view.emptyMessage {
                    McpRow { mcpDesc(message) }
                }
                ForEach(view.rows, id: \.name) { row in
                    McpRow {
                        OTHStack(spacing: .sm) {
                            mcpTitle(row.name)
                            if let detail = row.detail { SoftPill(text: detail, tone: .neutral) }
                        }
                    } trailing: {
                        if !mcpReadOnly {
                            Button(row.showLabel) { send(.show(name: row.name)) }
                                .buttonStyle(.bordered)
                                .disabled(!row.canShow || !view.canChange)
                        }
                    }
                }
                if !mcpReadOnly {
                    McpRow {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            TextField(view.addLabel, text: $name, prompt: Text(view.addPlaceholder))
                                .otField().autocorrectionDisabled()
                                .disabled(!view.canChange)
                            if let problem { mcpError(problem) }
                        }
                    } trailing: {
                        Button(view.addLabel) {
                            send(.hide(name: trimmed))
                            name = ""
                        }
                        .buttonStyle(.bordered)
                        .disabled(!view.canChange || trimmed.isEmpty || problem != nil)
                    }
                }
            }
        }
    }
}

/// The skills block of a repository's screen: each hidden or overridden skill with the same
/// inherit / shown / hidden menu as an MCP override row. Draws nothing until loaded.
struct SkillsRepositoryBlock: View {
    let view: SkillsRepositoryView
    let repositoryId: String
    let send: (Intent) -> Void

    @State private var name = ""

    private var trimmed: String { name.trimmingCharacters(in: .whitespaces) }
    private var problem: String? { trimmed.isEmpty ? nil : skillNameProblem(name: trimmed) }

    private func set(_ name: String, _ repositoryId: String, _ hidden: Bool?) {
        send(.mcp(input: .skills(.setRepository(name: name, repositoryId: repositoryId, hidden: hidden))))
    }

    var body: some View {
        if view.loaded {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(view.heading).otFont(.headline).foregroundStyle(Tokens.Colors.text)
                    .accessibilityAddTraits(.isHeader)
                    .frame(maxWidth: .infinity, alignment: .leading)
                mcpDesc(view.note).frame(maxWidth: .infinity, alignment: .leading)
                if let error = view.error { Banner(text: error, tone: .danger) }
                if let reason = view.disabledReason { mcpDesc(reason) }
                if let message = view.emptyMessage { mcpDesc(message) }
                SettingsCard {
                    ForEach(view.rows, id: \.name) { row in
                        SkillOverrideRow(row: row) { hidden in set(row.name, row.repositoryId, hidden) }
                    }
                    if !mcpReadOnly {
                        McpRow {
                            OTVStack(alignment: .leading, spacing: .xs) {
                                TextField(view.addLabel, text: $name, prompt: Text(view.addPlaceholder))
                                    .otField().autocorrectionDisabled()
                                    .disabled(!view.canChange)
                                if let problem { mcpError(problem) }
                            }
                        } trailing: {
                            Button(view.addLabel) {
                                set(trimmed, repositoryId, true)
                                name = ""
                            }
                            .buttonStyle(.bordered)
                            .disabled(!view.canChange || trimmed.isEmpty || problem != nil)
                        }
                    }
                }
            }
        }
    }
}

private struct SkillOverrideRow: View {
    let row: SkillOverrideRowView
    let onChoose: (Bool?) -> Void

    var body: some View {
        McpRow {
            OTVStack(alignment: .leading, spacing: .xs) {
                mcpTitle(row.name)
                (Text(row.statusLabel)
                    .foregroundColor(row.hidden ? Tokens.Colors.textMuted : Tone.success.color)
                    + Text(" · \(row.sourceLabel)").foregroundColor(Tokens.Colors.textMuted))
                    .otFont(.caption)
            }
        } trailing: {
            if mcpReadOnly {
                Text(row.options.first(where: \.selected)?.label ?? "")
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Picker(
                    "\(row.name): inherit, shown or hidden",
                    selection: Binding(
                        get: { row.options.firstIndex(where: \.selected) ?? 0 },
                        set: { index in
                            if row.options.indices.contains(index) { onChoose(row.options[index].hidden) }
                        }
                    )
                ) {
                    ForEach(Array(row.options.enumerated()), id: \.offset) { index, option in
                        Text(option.label).tag(index)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .fixedSize()
                .disabled(!row.canChange)
            }
        }
    }
}
