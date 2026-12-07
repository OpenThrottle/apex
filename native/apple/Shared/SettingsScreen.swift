// Settings, one page at a time (app-core's `SettingsPage`): General (connection, search, offline
// cache, dictation, the terminal's shell), Appearance (the terminal's font, size and theme too),
// Agents, Worktrees, Source control, MCP Servers, Connected agents and Devices (phone access and
// paired devices), each a grouped Form or a column of cards. The Mac lists the pages under Settings
// in its sidebar; iOS, which has no sidebar, shows them as an index list that pushes each page, the
// iOS Settings convention.

import SwiftUI

struct SettingsScreen: View {
    let view: SettingsView
    let send: (Intent) -> Void

    var body: some View {
        #if os(iOS)
        SettingsIndex(view: view, send: send)
        #else
        SettingsPageForm(page: view.page, view: view, send: send)
        #endif
    }
}

extension SettingsPage {
    /// The symbol beside the page in the iOS index.
    var icon: String {
        switch self {
        case .general: "gearshape"
        case .appearance: "paintpalette"
        case .agents: "cpu"
        case .worktrees: "arrow.triangle.branch"
        case .sourceControl: "arrow.triangle.pull"
        case .issues: "exclamationmark.circle"
        case .mcp: "puzzlepiece.extension"
        case .connectedAgents: "person.badge.key"
        case .devices: "iphone"
        }
    }
}

#if os(iOS)
/// The five pages as a list; tapping one shows it, with a back button to the list. Like the rest of
/// the shell it keeps no NavigationStack path: the page replaces the list in place, which also
/// works under the tab bar's More list, whose own navigation controller swallows nested pushes.
/// Settings opened from another screen (the composer's mic to Dictation, a repository to MCP
/// Servers) arrives on that page already shown.
private struct SettingsIndex: View {
    let view: SettingsView
    let send: (Intent) -> Void
    @State private var shown: SettingsPage?

    var body: some View {
        Group {
            if let page = shown {
                SettingsPageForm(page: page, view: view, send: send)
                    .navigationTitle(view.pages.first { $0.page == page }?.label ?? "Settings")
                    .toolbar {
                        ToolbarItem(placement: .navigation) {
                            Button { shown = nil } label: {
                                Label("Settings", systemImage: "chevron.backward")
                            }
                        }
                    }
            } else {
                List(view.pages, id: \.page) { entry in
                    Button {
                        shown = entry.page
                        send(.openSettingsPage(page: entry.page))
                    } label: {
                        OTHStack(spacing: .sm) {
                            Label(entry.label, systemImage: entry.page.icon)
                                .foregroundStyle(Tokens.Colors.text)
                            OTSpacer(minLength: .sm)
                            Image(systemName: "chevron.right")
                                .otFont(.caption, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                }
                .otFont(.body)
            }
        }
        .onChange(of: view.page, initial: true) { _, page in
            // Tab › Settings opens General, which shows the list; any other page, or a scroll
            // request, came from a deep link and is shown at once.
            if shown == nil, page != .general || view.reveal != nil { shown = page }
        }
        .onChange(of: view.reveal?.token) { _, token in
            if token != nil { shown = view.page }
        }
    }
}
#endif

/// One page of Settings: a grouped Form for the pages of system rows (General, Agents, Devices),
/// and a plain scrolling column for the pages that draw their own cards (Appearance, Worktrees,
/// Source control, MCP Servers), whose headings then sit on the page background as on Usage. A
/// Form would wrap such a page in one more box of its own.
private struct SettingsPageForm: View {
    let page: SettingsPage
    let view: SettingsView
    let send: (Intent) -> Void
    @Environment(\.forgetPairing) private var forgetPairing: (() -> Void)?
    @State private var revoking: DeviceRowView?

    var body: some View {
        // Another screen can send the user to one section (the composer's mic to Dictation).
        ScrollViewReader { proxy in
            content.onChange(of: view.reveal?.token, initial: true) { _, _ in
                guard let reveal = view.reveal else { return }
                // Just below the top edge, so the section's heading clears the window's title bar.
                withAnimation { proxy.scrollTo(reveal.anchor, anchor: UnitPoint(x: 0.5, y: 0.08)) }
            }
        }
    }

    @ViewBuilder private var content: some View {
        switch page {
        case .general: form { general }
        case .agents: form { agents }
        case .devices: form { devices }
        case .connectedAgents: form { ConnectedAgentsSettingsPage(view: view.agentClients, send: send) }
        case .appearance: cardPage { AppearanceSettingsPage() }
        case .worktrees:
            cardPage {
                WorktreesSettingsSection(view: view.worktrees, send: send)
                ScheduledWorktreesSettingsSection(view: view.scheduledWorktrees, send: send)
            }
        case .sourceControl: cardPage { SourceControlSettingsSection(view: view.sourceControl, send: send) }
        case .issues: cardPage { IssuesSettingsSection(view: view.issues, send: send) }
        case .mcp: cardPage { McpServersSettingsSection(view: view.mcp, send: send) }
        }
    }

    private func cardPage<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) { content() }
                .otPadding(.lg)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .otFont(.body)
        .background(Tokens.Colors.surface)
    }

    private func form<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        Form { content() }
        .otFont(.body)
        .formStyle(.grouped)
        // The palette's surface, not the system's neutral grey, behind the grouped rows.
        .scrollContentBackground(.hidden)
        .background(Tokens.Colors.surface)
        .confirmationDialog(
            "Revoke \(revoking?.name ?? "this device")?",
            isPresented: Binding(get: { revoking != nil }, set: { if !$0 { revoking = nil } }),
            titleVisibility: .visible,
            presenting: revoking
        ) { device in
            Button("Revoke", role: .destructive) { send(.revokeDevice(deviceId: device.id)) }
        } message: { _ in
            Text("It is disconnected at once and has to pair again to come back.")
        }
    }

    /// Connection, search, the offline cache and dictation.
    @ViewBuilder private var general: some View {
        SettingsFormSection("Connection") {
            LabeledContent("Status") {
                OTHStack(spacing: .sm) {
                    Circle().fill(view.connectionTone.color).frame(width: 8, height: 8)
                    Text(view.connectionLabel)
                }
            }
            if let detail = view.connectionDetail { LabeledContent("Detail", value: detail) }
            LabeledContent("Socket") {
                Text(view.socketPath).textSelection(.enabled).multilineTextAlignment(.trailing)
            }
            LabeledContent("Latency", value: view.latencyMs.map { "\($0) ms" } ?? "n/a")
            Button("Refresh") { send(.refresh) }
            if let forgetPairing {
                Button("Forget this daemon", role: .destructive, action: forgetPairing)
            }
        }
        SettingsFormSection("Search") {
            LabeledContent("Mode", value: view.searchMode ?? "n/a")
            if let note = view.searchNote {
                Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            ModelDownloadRows(view: view.model, send: send)
        }
        SettingsFormSection("Offline cache") {
            LabeledContent("Path") {
                Text(view.cachePath ?? "Not configured")
                    .textSelection(.enabled).multilineTextAlignment(.trailing)
            }
            LabeledContent(
                "Saved", value: view.cacheSavedAtMs.map(formatDate(ms:)) ?? "Never"
            )
        }
        if let wake = view.wake {
            WakeSection(wake: wake, send: send)
        }
        if let notifications = view.notifications {
            NotificationsSection(notifications: notifications, send: send)
        }
        SettingsFormSection("Composer") {
            Toggle(isOn: Binding(
                get: { view.liveMarkdown },
                set: { send(.setLiveMarkdown(enabled: $0)) }
            )) {
                Text(view.liveMarkdownLabel)
                Text(view.liveMarkdownDescription)
            }
        }
        DictationSettingsSection(view: view.dictation, send: send)
        TerminalShellSection(view: view.terminal, send: send)
        #if os(macOS)
        CommandLineToolsSettingsSection()
        UninstallSettingsSection(send: send)
        #endif
    }

    /// Each agent CLI: version, login and the billed account; then the background text generator.
    @ViewBuilder private var agents: some View {
        SettingsFormSection("Agents") {
            if !view.agentsLoaded {
                Text(view.agentsError ?? "Checking the agent CLIs…")
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.agents, id: \.id) { agent in AgentRow(agent: agent, send: send) }
            if view.agentsLoaded, let error = view.agentsError {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
            }
            if let note = view.agentsPathNote { AgentPathNote(note: note) }
            OTHStack(spacing: .sm) {
                Button("Refresh") { send(.refreshAgents) }
                    .disabled(!view.canRefreshAgents)
                    .help(view.refreshAgentsDisabledReason ?? "Read the agent CLIs again")
                if view.agentsRefreshing { ProgressView().controlSize(.small) }
            }
        }
        if let extra = view.extraPath {
            SettingsFormSection(extra.title) { ExtraPathSection(extra: extra, send: send) }
        }
        TextGenSettingsSection(view: view.textgen, send: send)
        LocalModelsSettingsSection(view: view.localModels, send: send)
    }

    /// Phone access (the Mac only: a phone cannot change it), pairing and the paired devices.
    @ViewBuilder private var devices: some View {
        if let phone = view.phoneAccess {
            PhoneAccessSection(phone: phone, send: send)
        }
        SettingsFormSection("Paired devices") {
            if let pairing = view.pairing {
                PairingCode(pairing: pairing, send: send) { send(.dismissPairing) }
            } else if forgetPairing == nil {
                // A phone cannot pair other phones, so only the Mac shows the button.
                HStack {
                    Button("Pair a phone…") { send(.startPairing) }
                        .disabled(!view.canPair)
                    if view.pairNeedsPhoneAccess, let phone = view.phoneAccess {
                        Button("Turn on phone access") { send(.setPhoneAccess(enabled: true)) }
                            .disabled(!phone.canChange)
                    }
                    if view.pairingBusy { ProgressView().controlSize(.small) }
                }
                if view.pairNeedsPhoneAccess {
                    Text("A phone can pair only while phone access is on: it is what lets a phone reach this Mac. Turn it on here or above, then pair.")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                } else if let reason = view.pairDisabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            if let error = view.devicesError {
                Text(error).otFont(.body).foregroundStyle(Tokens.Colors.toneDanger)
            }
            if let notice = view.devicesNotice {
                Label(notice, systemImage: "checkmark.circle")
                    .otFont(.body).foregroundStyle(Tokens.Colors.toneSuccess)
            }
            if view.devices.isEmpty {
                Text(view.devicesEmptyMessage).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                ForEach(view.devices, id: \.id) { device in
                    HStack {
                        LabeledContent(
                            device.name,
                            value: device.lastSeenMs.map { "Seen \(formatDate(ms: $0))" }
                                ?? "Never connected"
                        )
                        if device.canRevoke {
                            Button("Revoke", role: .destructive) { revoking = device }
                        }
                    }
                }
            }
        }
    }
}

/// "Wake this Mac for scheduled runs": the switch, what it costs, and why a wake could not be
/// registered (macOS lets only an administrator do it). app-core's view decides every word.
private struct WakeSection: View {
    let wake: WakeView
    let send: (Intent) -> Void

    var body: some View {
        SettingsFormSection("Scheduled runs") {
            Toggle(
                "Wake this Mac for scheduled runs",
                isOn: Binding(
                    get: { wake.enabled },
                    set: { send(.setWakeForSchedules(enabled: $0)) }
                )
            )
            .disabled(!wake.canChange)
            OTHStack(spacing: .sm) {
                Circle().fill(wake.tone.color).frame(width: 8, height: 8)
                Text(wake.status).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                if wake.busy { ProgressView().controlSize(.small) }
            }
            if let reason = wake.changeDisabledReason, !wake.canChange {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let error = wake.error {
                Text(error).otFont(.body).foregroundStyle(Tokens.Colors.toneDanger)
            }
            Text(wake.explanation).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
    }
}

/// "Notify about scheduled runs": this device's switch and whether completed runs count too.
/// app-core decides when to notify and what to say; the Mac and the phone each keep their own.
private struct NotificationsSection: View {
    let notifications: NotificationsView
    let send: (Intent) -> Void

    var body: some View {
        SettingsFormSection("Notifications") {
            Toggle(
                "Notify about scheduled runs",
                isOn: Binding(
                    get: { notifications.enabled },
                    set: { send(.setNotificationsEnabled(enabled: $0)) }
                )
            )
            Picker(
                "Notify about",
                selection: Binding(
                    get: { notifications.everyRun },
                    set: { send(.setNotifyEveryRun(everyRun: $0)) }
                )
            ) {
                Text("Failures only").tag(false)
                Text("Every run").tag(true)
            }
            .pickerStyle(.segmented)
            .disabled(!notifications.canPickScope)
            if let note = notifications.deliveryNote {
                Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Text(notifications.explanation).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
    }
}

/// Phone access: the switch that lets phones reach the daemon, with the addresses it listens on and
/// tells phones to use. The daemon applies a change at once and saves it.
private struct PhoneAccessSection: View {
    let phone: PhoneAccessView
    let send: (Intent) -> Void
    @State private var bind = ""
    @State private var advertise = ""

    var body: some View {
        SettingsFormSection("Phone access") {
            Toggle(
                "Let phones reach this Mac",
                isOn: Binding(
                    get: { phone.enabled },
                    set: { send(.setPhoneAccess(enabled: $0)) }
                )
            )
            .disabled(!phone.canChange)
            OTHStack(spacing: .sm) {
                Circle().fill(phone.tone.color).frame(width: 8, height: 8)
                Text(phone.status).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                if phone.busy { ProgressView().controlSize(.small) }
            }
            if let reason = phone.changeDisabledReason, !phone.canChange {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let error = phone.error {
                Text(error).otFont(.body).foregroundStyle(Tokens.Colors.toneDanger)
            }
            if let notice = phone.notice {
                Label(notice, systemImage: "checkmark.circle")
                    .otFont(.body).foregroundStyle(Tokens.Colors.toneSuccess)
            }
            Text(phone.explanation).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            if !phone.addresses.isEmpty {
                LabeledContent("A pairing code points at", value: phone.addresses.joined(separator: ", "))
            }
            if let fingerprint = phone.fingerprint {
                LabeledContent("Certificate") {
                    Text(fingerprint).otFont(.caption, design: .monospaced)
                        .textSelection(.enabled).multilineTextAlignment(.trailing)
                }
            }
            TextField("Listen on (host:port)", text: $bind, prompt: Text("0.0.0.0:7420"))
                .otField()
                .disabled(!phone.canChange)
            TextField(
                "Tell phones to use (comma-separated)", text: $advertise,
                prompt: Text("192.168.1.20:7420, my-mac.tailnet.ts.net:7420")
            )
            .otField()
            .disabled(!phone.canChange)
            Button("Save addresses") {
                send(.setPhoneAddresses(bind: bind, advertise: advertise))
            }
            .disabled(!phone.canChange || (bind == phone.bind && advertise == phone.advertise))
        }
        .onAppear(perform: reset)
        .onChange(of: phone.bind) { _, _ in reset() }
        .onChange(of: phone.advertise) { _, _ in reset() }
    }

    /// Show what the daemon has saved.
    private func reset() {
        bind = phone.bind
        advertise = phone.advertise
    }
}

/// The one-time code: a QR code to scan, the same text to paste, and what the phone will connect to.
private struct PairingCode: View {
    let pairing: PairingView
    let send: (Intent) -> Void
    let dismiss: () -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text("Scan this with the OpenThrottle app on your phone, or paste the code below.")
                .otFont(.body)
            QRCodeView(text: pairing.payload)
                .frame(maxWidth: .infinity)
            Text(pairing.payload)
                .otFont(.caption, design: .monospaced)
                .textSelection(.enabled)
                .lineLimit(3)
                .foregroundStyle(Tokens.Colors.textMuted)
            LabeledContent("Reach it at", value: pairing.addresses.joined(separator: ", "))
            LabeledContent("Certificate") {
                Text(pairing.fingerprint).otFont(.caption, design: .monospaced)
                    .textSelection(.enabled).multilineTextAlignment(.trailing)
            }
            Text("Works once, until \(formatDate(ms: pairing.expiresAtMs)). The phone must be on this network or on Tailscale.")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            HStack {
                Button("Copy code") { send(.copyText(text: pairing.payload, label: "pairing code")) }
                Spacer()
                Button("Done", action: dismiss)
            }
        }
        .otPadding(.vertical, .xs)
    }
}

/// Why agents may be missing: where PATH came from, the shell's error, what to do, and the PATH.
private struct AgentPathNote: View {
    let note: AgentPathNoteView

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Text(note.summary).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            if let error = note.shellError {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Text(note.hint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            if let retry = note.retry {
                Text(retry).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .textSelection(.enabled)
    }
}

/// Extra PATH folders: the saved folders (an "Add Folder…" panel and a Remove button per folder on
/// the Mac; a phone cannot change them, so it only reads) and the PATH agents run with.
private struct ExtraPathSection: View {
    let extra: ExtraPathView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(extra.explanation).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            if extra.folders.isEmpty {
                Text(extra.emptyLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(extra.folders, id: \.self) { folder in
                OTHStack(spacing: .sm) {
                    Text(folder).otFont(.caption, design: .monospaced).textSelection(.enabled)
                    OTSpacer(minLength: .sm)
                    #if os(macOS)
                    Button("Remove", role: .destructive) { send(.removeExtraPath(folder: folder)) }
                        .disabled(!extra.canChange)
                        .help(extra.changeDisabledReason ?? "Stop searching this folder")
                    #endif
                }
            }
            if let error = extra.error {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
            }
            #if os(macOS)
            OTHStack(spacing: .sm) {
                Button("Add Folder…", action: pickFolder)
                    .disabled(!extra.canChange)
                    .help(extra.changeDisabledReason ?? "Choose a folder to search for agent CLIs")
                if extra.busy { ProgressView().controlSize(.small) }
            }
            #else
            if let reason = extra.changeDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            #endif
            Text(extra.effective)
                .otFont(.caption, design: .monospaced)
                .foregroundStyle(Tokens.Colors.textMuted)
                .textSelection(.enabled)
        }
    }

    #if os(macOS)
    private func pickFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = "Add"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        send(.addExtraPath(folder: url.path))
    }
    #endif
}

/// One agent CLI: its version, whether it can run, and the account a run on it would bill.
private struct AgentRow: View {
    let agent: AgentRowView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            OTHStack(spacing: .sm) {
                Circle().fill(agent.tone.color).frame(width: 8, height: 8)
                Text(agent.name).otFont(.body, weight: .medium)
                if let version = agent.version {
                    Text(version).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTSpacer(minLength: .sm)
                Text(agent.statusLabel).otFont(.caption).foregroundStyle(agent.tone.color)
            }
            if let account = agent.account {
                Label(account, systemImage: "person.crop.circle")
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
            } else if let note = agent.accountNote {
                Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let fix = agent.fix {
                Text(fix).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                    .textSelection(.enabled)
            }
            if let install = agent.install {
                OTVStack(alignment: .leading, spacing: .xs) {
                    if let url = URL(string: install.url) {
                        Link(install.linkLabel, destination: url).otFont(.caption)
                    }
                    ForEach(install.commands, id: \.self) { command in
                        OTHStack(spacing: .sm) {
                            Text(command).otFont(.caption, design: .monospaced)
                                .textSelection(.enabled)
                            Button(install.copyLabel) { send(.copyText(text: command, label: "command")) }
                                .buttonStyle(.borderless).otFont(.caption)
                        }
                    }
                    Text(install.refreshHint).otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
            }
        }
    }
}

/// Settings › Dictation: the speech model, the button that downloads it, and how dictation has been
/// used. app-core's `DictationSettingsView` decides every word; later dictation settings become
/// more rows here.
private struct DictationSettingsSection: View {
    let view: DictationSettingsView
    let send: (Intent) -> Void

    var body: some View {
        SettingsFormSection(view.title) {
            if let note = view.unavailableNote {
                Text(note).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                LabeledContent(view.modelTitle) {
                    OTHStack(spacing: .sm) {
                        if view.model.status == .downloading, view.model.percent == nil {
                            ProgressView().controlSize(.small)
                        }
                        Text(view.statusLabel).foregroundStyle(view.statusTone.color)
                    }
                }
                if view.model.status == .downloading, let percent = view.model.percent {
                    ProgressView(value: Double(percent), total: 100)
                        .accessibilityLabel("Speech model download")
                }
                if let language = view.language {
                    LabeledContent("Language", value: language)
                }
                if let detail = view.detail {
                    Text(detail)
                        .otFont(.caption)
                        .foregroundStyle(view.model.status == .failed ? Tokens.Colors.toneDanger : Tokens.Colors.textMuted)
                }
                if let action = view.actionLabel {
                    Button(action) { send(.installDictationModel) }
                }
            }
            if let usage = view.usage {
                LabeledContent("Usage") {
                    Text(usage).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
        }
        .id(view.anchor)
    }
}
