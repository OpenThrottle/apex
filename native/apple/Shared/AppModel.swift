// Bridges the Rust app (app-core through ot-ffi) into SwiftUI. The driver pushes each AppView on a
// Rust thread, at most once per frame; the model republishes it on the main actor. It keeps nothing
// else: navigation, selection and every enabled/disabled decision live in app-core.

import Combine
import Foundation
import SwiftUI

@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var view: AppView?
    /// The few fields the scene's menus, menu-bar item and launch tasks read, published only when
    /// one of them changes. They observe this rather than the model, which changes on every push.
    let chrome = AppChrome()
    #if os(macOS)
    /// Asks for the main window: brought forward, or opened again after it was closed. The menu
    /// bar, its quick actions and a tapped notification all ask here, and the scene answers
    /// (`MenuBarLabel`), since only a scene can open a window.
    let windowRequests = PassthroughSubject<Void, Never>()
    func showWindow() { windowRequests.send() }
    #endif
    /// The Mac shows the schedule list and an open schedule side by side. app-core carries the live
    /// list with the detail and the editor, so these read it from the current screen.
    var scheduleList: ScheduledView? {
        switch view?.screen {
        case let .scheduled(list): list
        case let .scheduleDetail(_, list): list
        case let .scheduleEditor(_, list, _): list
        default: nil
        }
    }
    var scheduleDetail: ScheduleDetailView? {
        switch view?.screen {
        case let .scheduleDetail(detail, _): detail
        case let .scheduleEditor(_, _, detail): detail
        default: nil
        }
    }
    /// The chat dock of the open plan or task, if either is showing.
    private var detailDock: DockView? {
        switch view?.screen {
        case let .planDetail(detail): detail.dock
        case let .taskDetail(detail): detail.dock
        default: nil
        }
    }
    private var handle: AppHandle?
    /// Posts scheduled-run notifications; a tap opens the run's chat.
    private let notifier = ScheduleNotifier()
    /// Copies text and opens links for toasts.
    private let platform = SystemPlatform()

    init(source: Source, startTab: Tab? = nil, script: [String]? = nil) {
        if let script { self.script = script }
        let listener = Listener(model: self)
        let cacheDir = Self.cacheDirectory()
        // On-device dictation for the composer; nil below macOS 26 / iOS 26, which hides the mic.
        let dictation = makeDictationEngine()
        notifier.onOpenChat = { [weak self] chatId in self?.openChatFromNotification(chatId) }
        switch source {
        case let .demo(linesPerSecond, autostart, onboarding):
            handle = AppHandle.demo(
                listener: listener, linesPerSecond: linesPerSecond, autostart: autostart,
                startOnRun: false, cacheDir: cacheDir, dictation: dictation, notifier: notifier,
                platform: platform, onboarding: onboarding
            )
        case let .daemon(socket):
            handle = AppHandle.daemon(
                listener: listener, socket: socket, cacheDir: cacheDir, dictation: dictation, notifier: notifier,
                platform: platform
            )
        case let .remote(addresses, fingerprint, token):
            handle = AppHandle.remote(
                listener: listener, addresses: addresses, fingerprint: fingerprint, token: token,
                cacheDir: cacheDir, dictation: dictation, notifier: notifier,
                platform: platform
            )
        }
        // A terminal's output reaches its widget without a view: app-core says when to pull.
        handle?.setTerminalBytesListener(listener: TerminalBytesNotifier(model: self))
        // Chat day sections follow the local clock: tell app-core the offset now and when it moves.
        sendUtcOffset()
        timeZoneObserver = NotificationCenter.default.addObserver(
            forName: NSNotification.Name.NSSystemTimeZoneDidChange, object: nil, queue: .main
        ) { [weak self] _ in
            Task { @MainActor in self?.sendUtcOffset() }
        }
        if let startTab {
            send(.openTab(tab: startTab))
        }
        // `OT_APP_SETTINGS_SECTION=mcp` opens Settings on its MCP Servers page, and `general`,
        // `appearance`, `terminal`, `agents`, `worktrees`, `source-control` or `devices` on that page, as the
        // Dioxus app does (screenshots).
        if let section = ProcessInfo.processInfo.environment["OT_APP_SETTINGS_SECTION"] {
            let pages: [String: SettingsPage] = [
                "general": .general, "appearance": .appearance, "agents": .agents,
                "worktrees": .worktrees, "source-control": .sourceControl, "connected-agents": .connectedAgents, "devices": .devices,
            ]
            if section == "mcp" {
                send(.openMcpSettings)
            } else if section == "local-models" {
                send(.openLocalModelsSettings)
            } else if let page = pages[section] {
                send(.openTab(tab: .settings))
                send(.openSettingsPage(page: page))
            } else {
                NSLog("OT_APP_SETTINGS_SECTION: unknown section \(section); try general, appearance, terminal, agents, worktrees, source-control, mcp, connected-agents or devices")
            }
        }
        // `OT_APP_OPEN_REPOSITORY=<id>` opens a repository's screen and `OT_APP_MCP_IMPORT=1` its
        // "Import from .mcp.json" list, as the Dioxus app does (screenshots).
        let env = ProcessInfo.processInfo.environment
        if let repositoryId = env["OT_APP_OPEN_REPOSITORY"] {
            send(.openRepository(repositoryId: repositoryId))
            if env["OT_APP_MCP_IMPORT"] != nil {
                send(.mcp(input: .import(.open(repositoryId: repositoryId))))
            }
        }
        // The multi-repository screens, as the Dioxus app opens them (screenshots): `OT_APP_OPEN_PROJECT`,
        // `OT_APP_OPEN_CHAT` (an id or `new`), `OT_APP_WORKTREE_APPROVAL=<repository id>`,
        // `OT_APP_NEW_CHAT_WORKTREE=<id>,<id>`, `OT_APP_ADD_REPOSITORIES=1`, `OT_APP_REWIND_TURN=<turn id>`
        // (with `OT_APP_REWIND_CONFIRM=1` to rewind and show the marker) and `OT_APP_CHANGES=open`.
        // The demo catalog loads a moment after launch; open the screens once it is there.
        Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 800_000_000)
            guard let self else { return }
            // `OT_APP_ISSUES_TRACKER=linear|jira` binds the demo repository to a demo Linear or Jira
            // tracker, as the Dioxus app does (screenshots); app-core says which intents do it.
            if let tracker = env["OT_APP_ISSUES_TRACKER"] {
                for intent in demoIssueTrackerIntents(tracker: tracker) {
                    send(intent)
                    try? await Task.sleep(nanoseconds: 700_000_000)
                }
                try? await Task.sleep(nanoseconds: 2_500_000_000)
            }
            if let projectId = env["OT_APP_OPEN_PROJECT"] { send(.openProject(projectId: projectId)) }
            // `OT_APP_REPOSITORY_TAB=skills|checkouts` opens that tab of the repository, `OT_APP_OPEN_SKILL=<folder>`
            // a skill's screen and `OT_APP_SKILL_FILE=<path>` one of its files, as the Dioxus app does (screenshots).
            if let tab = env["OT_APP_REPOSITORY_TAB"] {
                switch tab {
                case "skills": send(.repositoryDetail(input: .setTab(tab: .skills)))
                case "checkouts": send(.repositoryDetail(input: .setTab(tab: .checkouts)))
                default: break
                }
            }
            if let folder = env["OT_APP_OPEN_SKILL"] {
                send(.repositorySkills(input: .open(path: folder)))
                if let file = env["OT_APP_SKILL_FILE"] {
                    try? await Task.sleep(nanoseconds: 800_000_000)
                    send(.repositorySkills(input: .selectFile(path: file)))
                }
            }
            if let chat = env["OT_APP_OPEN_CHAT"] {
                let chatId = chat == "new" ? nil : chat
                send(.openChat(chatId: chatId))
                try? await Task.sleep(nanoseconds: 1_800_000_000)
            }
            // `OT_APP_OPEN_ISSUE=<key>` opens that issue (the demo's are `101` to `106`) and
            // `OT_APP_ISSUES_STAGE=edit|delete|assignees|labels|type|milestone|new-issue|new-issue-labels|duplicate`
            // stages one more state, as the Dioxus app does (screenshots).
            if let key = env["OT_APP_OPEN_ISSUE"] {
                let issues = { (input: IssuesInput) in self.send(.issues(input: input)) }
                issues(.refresh)
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                issues(.openIssue(key: key))
                try? await Task.sleep(nanoseconds: 1_500_000_000)
                switch env["OT_APP_ISSUES_STAGE"] {
                case "edit": issues(.startEdit(commentId: nil))
                case "delete": issues(.requestDelete(commentId: nil))
                case "assignees": issues(.openPicker(kind: .assignees))
                case "labels": issues(.openPicker(kind: .labels))
                case "type": issues(.openPicker(kind: .issueType))
                case "milestone": issues(.openPicker(kind: .milestone))
                case "new-issue": issues(.startNewIssue)
                case "new-issue-labels":
                    issues(.startNewIssue)
                    try? await Task.sleep(nanoseconds: 500_000_000)
                    issues(.openPicker(kind: .newIssueLabels))
                case "duplicate": issues(.transition(transitionId: "close:duplicate"))
                default: break
                }
            }
            if env["OT_APP_DRAWER"] != nil { send(.toggleChatDrawer) }
            if let repositoryId = env["OT_APP_WORKTREE_APPROVAL"] {
                send(.openWorktreeApproval(repositoryId: repositoryId))
            }
            for repositoryId in (env["OT_APP_NEW_CHAT_WORKTREE"] ?? "").split(separator: ",") {
                send(.toggleWorktreeRepository(repositoryId: String(repositoryId)))
            }
            if env["OT_APP_ADD_REPOSITORIES"] != nil {
                send(.threadRepositories(input: .openPicker))
            }
            if let turnId = env["OT_APP_REWIND_TURN"] {
                send(.rewind(input: .start(turnId: turnId)))
                if env["OT_APP_REWIND_CONFIRM"] != nil {
                    try? await Task.sleep(nanoseconds: 1_500_000_000)
                    send(.rewind(input: .confirm))
                    try? await Task.sleep(nanoseconds: 1_500_000_000)
                    send(.rewind(input: .cancel))
                }
            }
        }
        // `OT_APP_TOASTS=sample` raises one toast of each kind, as the Dioxus app does (screenshots).
        if env["OT_APP_TOASTS"] == "sample" {
            send(.showSampleToasts)
        }
        if let script = env["OT_APP_REPOSITORY_FLOW"] {
            let delay = UInt64(env["OT_APP_STEP_DELAY_MS"] ?? "") ?? 0
            Task { @MainActor [weak self] in await self?.runRepositoryFlow(script, delayMs: delay) }
        }
    }

    /// `OT_APP_REPOSITORY_FLOW=<step>;<step>…`, as the Dioxus app reads it (screenshots): `folder`,
    /// `browse:<path>`, `choose:<path>`, `clone`, `new`, `forge:<id>`, `owner:<id>`, `url:<text>`,
    /// `name:<text>`, `start-clone`, `create`, `publish`. `OT_APP_STEP_DELAY_MS` pauses before each.
    private func runRepositoryFlow(_ script: String, delayMs: UInt64) async {
        for step in script.split(separator: ";") {
            if delayMs > 0 { try? await Task.sleep(nanoseconds: delayMs * 1_000_000) }
            let parts = step.split(separator: ":", maxSplits: 1).map(String.init)
            let verb = parts[0].trimmingCharacters(in: .whitespaces)
            let arg = parts.count > 1 ? parts[1] : ""
            switch verb {
            case "folder": send(.addRepository(input: .open(action: .addFolder)))
            case "browse": send(.addRepository(input: .browseTo(path: arg)))
            case "choose": send(.addRepository(input: .folderChosen(path: arg)))
            case "clone": send(.addRepository(input: .open(action: .clone)))
            case "new": send(.addRepository(input: .open(action: .newProject)))
            case "forge": send(.addRepository(input: .selectForge(forge: arg)))
            case "owner": send(.addRepository(input: .selectOwner(owner: arg)))
            case "url": send(.addRepository(input: .setUrl(text: arg)))
            case "name": send(.addRepository(input: .setName(text: arg)))
            case "start-clone": send(.addRepository(input: .startClone))
            case "create": send(.addRepository(input: .createProject))
            case "publish": send(.publish(input: .open))
            default: NSLog("OT_APP_REPOSITORY_FLOW: unknown step \(verb)")
            }
        }
    }

    private var timeZoneObserver: NSObjectProtocol?

    deinit {
        if let timeZoneObserver { NotificationCenter.default.removeObserver(timeZoneObserver) }
    }

    private func sendUtcOffset() {
        send(.setUtcOffset(seconds: Int32(TimeZone.autoupdatingCurrent.secondsFromGMT())))
        send(.setDeviceTimezone(timezone: TimeZone.autoupdatingCurrent.identifier))
    }

    /// A notification was tapped: show the run's chat, through the intent every chat link uses.
    private func openChatFromNotification(_ chatId: String) {
        #if os(macOS)
        showWindow()
        #endif
        send(.openChat(chatId: chatId))
    }

    func send(_ intent: Intent) {
        if TerminalTiming.on {
            if case .newTerminal = intent { TerminalTiming.log("open.asked") }
            if case .focusTerminal = intent { TerminalTiming.log("switch.asked") }
        }
        handle?.send(intent: intent)
    }

    /// What the Mac app is doing about its daemon (`DaemonService.lifecycle`), for the banner.
    func daemonLifecycle(_ lifecycle: DaemonLifecycle) {
        handle?.daemonLifecycle(lifecycle: lifecycle)
    }

    /// What a terminal has gained since `from` (everything, after a new `epoch`): the panel's
    /// widget pulls its bytes here rather than carrying them in the view.
    func terminalBytes(terminalId: String, epoch: UInt64, from: UInt64) -> TerminalBytes? {
        handle?.terminalBytes(terminalId: terminalId, epoch: epoch, from: from)
    }

    /// The terminal widgets listening for their buffer to grow, by terminal id: one closure per id,
    /// owned by the coordinator that registered it. Main actor only.
    private var terminalBytesObservers: [String: (owner: ObjectIdentifier, pull: @MainActor () -> Void)] = [:]

    /// Call `pull` (on the main actor) whenever terminal `terminalId`'s buffer grows, until `owner`
    /// stops observing. `pull` must not keep `owner` alive.
    func observeTerminalBytes(_ terminalId: String, owner: AnyObject, _ pull: @escaping @MainActor () -> Void) {
        terminalBytesObservers[terminalId] = (ObjectIdentifier(owner), pull)
    }

    /// A newer widget for the same terminal may have taken the slot: only the owner's own is removed.
    func stopObservingTerminalBytes(_ terminalId: String, owner: AnyObject) {
        if terminalBytesObservers[terminalId]?.owner == ObjectIdentifier(owner) {
            terminalBytesObservers[terminalId] = nil
        }
    }

    fileprivate func terminalBytesReady(_ terminalId: String) {
        terminalBytesObservers[terminalId]?.pull()
    }

    /// A project's cached picture, from the app's avatar cache (it shows offline too).
    func avatar(_ ref: AvatarRef) -> AvatarImage? {
        handle?.avatar(projectId: ref.projectId, version: ref.version)
    }

    /// A Binding for the selected tab: reads the view, writes an intent.
    var tab: Binding<Tab> {
        Binding(get: { self.view?.tab ?? .plans }, set: { self.send(.openTab(tab: $0)) })
    }

    fileprivate func receive(_ view: AppView) {
        #if os(iOS)
        // iPadOS shows a scene's title in the app switcher and Stage Manager: what the chat in
        // focus needs, as the Mac's window title does.
        if self.view?.windowTitle != view.windowTitle {
            for scene in UIApplication.shared.connectedScenes {
                scene.title = view.windowTitle
            }
        }
        #endif
        self.view = view
        chrome.update(AppChrome.State(view))
        advanceScript(view)
    }

    // Screenshot driver: `OT_APP_SCRIPT=plan,run` opens the first plan (`plan:<id tail>` a given one), then its first run;
    // `OT_APP_SCRIPT=query:rust` searches; `OT_APP_SCRIPT=chat:Fix` selects the chat titled "Fix…" (`open:Fix` opens it full screen, as a phone does; `opennew` a new chat's); `send:hello` types and sends a message; `sched` opens the first schedule, `schedit` its editor, `schednew` a new one, `kind:once|interval|cron|atTime` switches the editor's kind; `cmdk:text` opens the ⌘K palette with `text` (`cmdk:#`: a plan id's tail). `task:3` opens the open plan's third task, `dock` expands its chat dock and `docksend:hello` sends from the dock. Each step fires once, when its screen is showing; `provider:codex` filters the Usage tab to one provider; `filter:Completed` picks the Plans filter chip whose label starts so; `newchat` opens a new chat's composer, `driver:local` picks its agent, `mic` presses its microphone; `install` presses Settings › Dictation's Download; `sidebar` hides the sidebar (⌘B).
    //
    // Profiling steps (`cargo xtask profile-app`, OT plan f7745a8b): `sleep:<ms>` waits; `type:<text>`
    // types into the composer one character at a time, `filtertype:<text>` into the Plans title
    // filter and `palettetype:<text>` into the ⌘K palette (opening it), each keystroke
    // `ScriptSteps.keystrokeMs` apart; `earlier` loads earlier turns; `scroll:top|bottom` jumps the
    // open conversation; `termsend:<text>` types into the focused terminal (`\n` is Return),
    // `termnext` focuses the next terminal tab and `panel:<points>` sets the terminal panel's
    // height; `tasknext` steps to the next task (J). `plan:<full id>` opens any plan, loaded in
    // the list or not, and `send:` waits until the composer can send.
    private var script: [String] = ScriptSteps.expand(
        (ProcessInfo.processInfo.environment["OT_APP_SCRIPT"] ?? "").split(separator: ",").map(String.init)
    )
    /// A `sleep:` step is counting down.
    private var scriptSleeping = false

    private func advanceScript(_ view: AppView) {
        guard let step = script.first else { return }
        if step.hasPrefix("sleep:") {
            guard !scriptSleeping else { return }
            scriptSleeping = true
            let ms = UInt64(step.dropFirst(6)) ?? 0
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: ms * 1_000_000)
                guard let self else { return }
                self.scriptSleeping = false
                self.script.removeFirst()
                if let view = self.view { self.advanceScript(view) }
            }
            return
        }
        // Steps that change only view-local state: nothing is pushed back, so carry on at once.
        if let local = ScriptSteps.localHook(step) {
            script.removeFirst()
            NotificationCenter.default.post(name: local.name, object: local.value)
            advanceScript(view)
            return
        }
        switch (step, view.screen) {
        case let ("plan", .plans(plans)):
            if let row = plans.rows.first { script.removeFirst(); send(.openPlan(planId: row.id)) }
        case _ where step.hasPrefix("plan:") && step.count == 5 + 36:
            // A full id opens the plan wherever it is, not only from the list's loaded page.
            script.removeFirst()
            send(.openPlan(planId: String(step.dropFirst(5))))
        case let (_, .plans(plans)) where step.hasPrefix("plan:"):
            // `plan:<id or its tail>` opens that plan instead of the first.
            let wanted = String(step.dropFirst(5))
            if let row = plans.rows.first(where: { $0.id.hasSuffix(wanted) }) {
                script.removeFirst()
                send(.openPlan(planId: row.id))
            }
        case (_, .chatList(_, .some)) where step.hasPrefix("draft:"),
             (_, .chat) where step.hasPrefix("draft:"):
            script.removeFirst()
            let text = String(step.dropFirst(6))
            send(.setChatDraft(text: text))
            send(.setChatCaret(position: UInt32(text.utf16.count)))
        case (_, .plans) where step.hasPrefix("titlefilter:"):
            script.removeFirst()
            send(.setPlanTitleFilter(title: String(step.dropFirst(12))))
        case _ where step.hasPrefix("commanderquery:"):
            script.removeFirst()
            send(.setCommanderQuery(query: String(step.dropFirst(15))))
        case ("opencommander", _):
            script.removeFirst()
            send(.openCommander)
        case ("earlier", .chatList(_, .some)), ("earlier", .chat):
            script.removeFirst()
            send(.loadEarlierTurns)
        case _ where step.hasPrefix("termsend:"):
            guard let id = view.terminalPanel.focused else { break }
            script.removeFirst()
            let text = String(step.dropFirst(9)).replacingOccurrences(of: "\\n", with: "\n")
            send(.terminalInput(terminalId: id, data: Data(text.utf8)))
        case ("termnext", _):
            script.removeFirst()
            send(.stepTerminal(direction: .next))
        case ("tasknext", .taskDetail):
            script.removeFirst()
            send(.stepTask(direction: .next))
        case let ("run", .planDetail(detail)):
            if let run = detail.runs.first {
                script.removeFirst()
                send(.openRun(planId: detail.planId, runId: run.id))
            }
        case (_, .chatList(let list, _)) where step.hasPrefix("chat:"):
            let prefix = String(step.dropFirst(5))
            let rows = list.sections.flatMap(\.rows)
            if let row = rows.first(where: { $0.title.hasPrefix(prefix) }) {
                script.removeFirst()
                send(.openChat(chatId: row.id))
            }
        case let (_, .planDetail(detail)) where step.hasPrefix("task:"):
            if let n = Int(step.dropFirst(5)), detail.tasks.indices.contains(n - 1) {
                script.removeFirst()
                send(.openTask(planId: detail.planId, taskId: detail.tasks[n - 1].id))
            }
        case ("dock", .planDetail), ("dock", .taskDetail):
            script.removeFirst()
            send(.setChatDockExpanded(expanded: true))
        case _ where step.hasPrefix("docksend:") && detailDock?.thread != nil:
            script.removeFirst()
            send(.setChatDraft(text: String(step.dropFirst(9))))
            send(.sendDockChat)
        case (_, .chatList(let list, _)) where step.hasPrefix("open:"):
            let prefix = String(step.dropFirst(5))
            if let row = list.sections.flatMap(\.rows).first(where: { $0.title.hasPrefix(prefix) }) {
                script.removeFirst()
                send(.openChat(chatId: row.id))
            }
        case ("opennew", .chatList):
            script.removeFirst()
            send(.openChat(chatId: nil))
        case let (_, .chatList(_, .some(chat))) where step.hasPrefix("send:"),
             let (_, .chat(chat, _)) where step.hasPrefix("send:"):
            // Opening a thread loads the composer's models and folders first, and a send before
            // that is refused without a word: wait for it.
            guard chat.composer.ready, chat.composer.canEdit else { break }
            script.removeFirst()
            send(.setChatDraft(text: String(step.dropFirst(5))))
            send(.sendChat)
        case let (_, .plans(plans)) where step.hasPrefix("cmdk:"):
            guard let row = plans.rows.first else { break }
            script.removeFirst()
            let text = String(step.dropFirst(5))
            send(.openCommander)
            send(.setCommanderQuery(query: text == "#" ? String(row.id.suffix(8)) : text))
        case let ("sched", .scheduled(list)):
            if let row = list.rows.first { script.removeFirst(); send(.openSchedule(scheduleId: row.id)) }
        case ("schedit", .scheduleDetail):
            script.removeFirst()
            send(.openScheduleEditor(scheduleId: scheduleDetail?.scheduleId))
        case ("schednew", .scheduled):
            script.removeFirst()
            send(.openScheduleEditor(scheduleId: nil))
        case (_, .scheduleEditor) where step.hasPrefix("kind:"):
            script.removeFirst()
            switch step.dropFirst(5) {
            case "once": send(.setScheduleKind(kind: .once))
            case "interval": send(.setScheduleKind(kind: .interval))
            case "cron": send(.setScheduleKind(kind: .cron))
            default: send(.setScheduleKind(kind: .atTime))
            }
        case (_, .search) where step.hasPrefix("query:"):
            script.removeFirst()
            send(.setQuery(query: String(step.dropFirst(6))))
            send(.submitQuery)
        case let ("install", .settings(settings)) where settings.dictation.actionLabel != nil:
            script.removeFirst()
            send(.installDictationModel)
        case ("sidebar", _):
            script.removeFirst()
            send(.toggleSidebar)
        // Project actions (plan 69db36ec): `actionform` opens the repository's add-action form,
        // `drawer` shows the thread's details, `runaction:<name>` runs that action from them and
        // `terminal` shows the terminal panel and `newterm` opens a new terminal in it.
        case let ("actionform", .repositoryDetail(detail)):
            script.removeFirst()
            send(.actions(repositoryId: detail.repositoryId, input: .new))
        case ("drawer", .chatList(_, .some)), ("drawer", .chat):
            script.removeFirst()
            send(.toggleChatDrawer)
        case let (_, .chatList(_, .some(chat))) where step.hasPrefix("runaction:"),
             let (_, .chat(chat, _)) where step.hasPrefix("runaction:"):
            let name = String(step.dropFirst(10))
            if let row = chat.drawer?.actions?.first(where: { $0.name == name }) {
                script.removeFirst()
                send(.runAction(actionId: row.actionId))
            }
        case _ where step.hasPrefix("palette:"):
            script.removeFirst()
            send(.openCommander)
            send(.setCommanderQuery(query: String(step.dropFirst(8))))
        case ("terminal", _):
            script.removeFirst()
            send(.toggleTerminalPanel)
        case ("newterm", _):
            script.removeFirst()
            send(.newTerminal)
        case ("newchat", .chatList):
            script.removeFirst()
            send(.openChat(chatId: nil))
        case (_, .chatList(_, .some)) where step.hasPrefix("driver:"),
             (_, .chat) where step.hasPrefix("driver:"):
            script.removeFirst()
            send(.setChatDriver(driver: String(step.dropFirst(7))))
        case ("mic", .chatList(_, .some)), ("mic", .chat):
            script.removeFirst()
            send(.toggleDictation)
        case let (_, .plans(plans)) where step.hasPrefix("filter:"):
            let label = String(step.dropFirst(7))
            if let chip = plans.filters.first(where: { $0.label.hasPrefix(label) }) {
                script.removeFirst()
                send(.setPlanFilter(filter: chip.filter))
            }
        case (_, .usage) where step.hasPrefix("provider:"):
            script.removeFirst()
            send(.setUsageProvider(provider: String(step.dropFirst(9))))
        default: break
        }
    }

    /// `OT_APP_CACHE_DIR` names another folder, so a second copy of the app (`cargo xtask
    /// daemon-repro`) does not write over this one's offline cache.
    private static func cacheDirectory() -> String? {
        if let dir = ProcessInfo.processInfo.environment["OT_APP_CACHE_DIR"], !dir.isEmpty {
            try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
            return dir
        }
        guard let base = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
        else { return nil }
        let dir = base.appendingPathComponent("ai.openthrottle.apex", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir.path
    }

    enum Source {
        case demo(linesPerSecond: UInt32, autostart: Bool, onboarding: String?)
        case daemon(socket: String)
        /// A paired phone: TCP+TLS pinned to the daemon's certificate, authenticated by the token.
        case remote(addresses: [String], fingerprint: String, token: String)

        /// The same switches the Dioxus app reads.
        static func fromEnvironment() -> Source {
            let env = ProcessInfo.processInfo.environment
            if env["OT_SOURCE"] == "daemon" {
                return .daemon(socket: DaemonStartPlan.socketPath(environment: env, home: NSHomeDirectory()))
            }
            return .demo(
                linesPerSecond: UInt32(env["OT_DEMO_LINES_PER_SECOND"] ?? "") ?? 200,
                autostart: env["OT_DEMO_AUTOSTART"] != nil,
                onboarding: env["OT_DEMO_ONBOARDING"]
            )
        }

        /// `OT_APP_START_TAB=plans|chats|scheduled|projects|repositories|search|usage|issues|settings`, for screenshots.
        static func startTabFromEnvironment() -> Tab? {
            switch ProcessInfo.processInfo.environment["OT_APP_START_TAB"] {
            case "plans": .plans
            case "chats": .chats
            case "scheduled": .scheduled
            case "projects": .projects
            case "repositories": .repositories
            case "search": .search
            case "usage": .usage
            case "issues": .issues
            case "settings": .settings
            default: nil
            }
        }
    }
}

/// What the app's scene reads from the view: its menus (Go, View, New Thread), the menu-bar item
/// and the tasks keyed on the daemon being online. A scene that observes the model is evaluated
/// again on every push, and SwiftUI then rebuilds the main menu and resets the window's root view,
/// which lays the whole window out again: while a reply streamed that cost more than the chat
/// itself. `state` is assigned only when it changes.
@MainActor
final class AppChrome: ObservableObject {
    struct State: Equatable {
        var tab: Tab?
        var canGoHistoryBack = false
        var canGoForward = false
        var sidebarHidden = false
        /// The thread beside the list or open on its own: whether it has session details to show,
        /// and whether they are showing (⌘I).
        var threadHasDrawer = false
        var threadDrawerOpen = false
        var connection: ConnectionStatus?

        init() {}

        init(_ view: AppView) {
            tab = view.tab
            canGoHistoryBack = view.canGoHistoryBack
            canGoForward = view.canGoForward
            sidebarHidden = view.sidebarHidden
            let thread: ChatView? = switch view.screen {
            case let .chatList(_, selected): selected
            case let .chat(chat, _): chat
            default: nil
            }
            threadHasDrawer = thread?.drawer != nil
            threadDrawerOpen = thread?.drawerOpen == true
            connection = view.connection.status
        }

        var online: Bool { connection == .online }
    }

    @Published private(set) var state = State()

    fileprivate func update(_ new: State) {
        if new != state { state = new }
    }
}

/// Hands each pushed `AppView` to the model on the main actor, newest wins. The driver pushes at most
/// once a frame, but one render can take longer than that (a streaming chat), and a main-actor task
/// per push then queues full copies of the app state behind it: stale frames, climbing memory, and a
/// main thread still busy long after the input stopped. So only the newest pending view is kept, and
/// at most one drain is scheduled at a time; a push that lands while one is pending replaces it.
private final class Listener: AppViewListener, @unchecked Sendable {
    /// Read and written on the main actor only (in `drain`).
    private weak var model: AppModel?
    private let lock = NSLock()
    /// The newest view not yet handed over, and whether a drain is scheduled to take it. Both under `lock`.
    private var pending: AppView?
    private var scheduled = false

    init(model: AppModel) {
        self.model = model
    }

    func render(view: AppView) {
        TerminalTiming.log("view.pushed")
        Signposts.pushed()
        lock.lock()
        pending = view
        let schedule = !scheduled
        scheduled = true
        lock.unlock()
        if schedule {
            Task { @MainActor [weak self] in self?.drain() }
        }
    }

    @MainActor
    private func drain() {
        lock.lock()
        let view = pending
        pending = nil
        scheduled = false
        lock.unlock()
        TerminalTiming.log("view.drained")
        if let view {
            let interval = Signposts.signposter.beginInterval("receive")
            model?.receive(view)
            Signposts.signposter.endInterval("receive", interval)
        }
        TerminalTiming.log("view.published")
    }
}

/// Told by app-core, on a Rust thread, that a terminal's buffer grew (plan a80e5bd0). It hops to the
/// main actor and lets the terminal's widget pull there, without a SwiftUI update in between. It holds
/// the model weakly, and the model's handle holds it: no cycle, and nothing runs after the model is gone.
private final class TerminalBytesNotifier: TerminalBytesListener, @unchecked Sendable {
    private weak var model: AppModel?

    init(model: AppModel) {
        self.model = model
    }

    func bytesReady(terminalId: String) {
        TerminalTiming.log("ready.heard")
        Task { @MainActor [weak self] in self?.model?.terminalBytesReady(terminalId) }
    }
}

/// Plan a80e5bd0: with `OT_TERMINAL_TIMING=1` the app writes `OTT swift <hop> <t_us> <bytes>` lines to
/// stderr (`t_us` is microseconds since the Unix epoch) at each hop of a terminal open and echo, for
/// the median and p95 in the runbook. Off, each call is one cached `Bool`.
enum TerminalTiming {
    static let on = ProcessInfo.processInfo.environment["OT_TERMINAL_TIMING"].map { $0 != "0" } ?? false

    static func log(_ hop: String, _ bytes: Int = 0) {
        guard on else { return }
        let t = UInt64((Date().timeIntervalSince1970 * 1_000_000).rounded())
        fputs("OTT swift \(hop) \(t) \(bytes)\n", stderr)
    }
}
