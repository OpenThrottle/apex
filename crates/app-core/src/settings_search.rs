//! "Search settings", the field at the top of the Settings sidebar (OT plan 01a253e4).
//!
//! It searches every page at once: the pages themselves (name and one-line description) and the
//! cards and rows on them (title and description), from [`INDEX`]. A query is split into words,
//! and a hit must hold every word somewhere in its title, description, card or page name, ignoring
//! case. Hits are ranked: the title starting with the query first, then a word of the title
//! starting with it, then every word in the title, then the rest; ties keep the sidebar's page
//! order. Picking a row hit opens its page, scrolled to the row and highlighted for a moment
//! (`Intent::OpenSettingsRow`); a page hit just opens the page.
//!
//! The behaviour is proposed and not yet confirmed by Matt (the plan's "Proposed" list).
//!
//! A row is found on its page by its [`setting_key`]: the UI's settings rows and cards carry the
//! key of their title as `data-setting`, so an index entry and the row it names meet as long as
//! their titles agree. A row whose title is not on screen (a card that is hidden for now) leaves
//! the page at its top.

use crate::settings::SettingsPage;

/// One searchable row or card: on `page`, inside the card `card` (empty for a card itself).
struct Indexed {
    page: SettingsPage,
    card: &'static str,
    title: &'static str,
    description: &'static str,
}

const fn row(
    page: SettingsPage,
    card: &'static str,
    title: &'static str,
    description: &'static str,
) -> Indexed {
    Indexed {
        page,
        card,
        title,
        description,
    }
}

const fn card(page: SettingsPage, title: &'static str, description: &'static str) -> Indexed {
    row(page, "", title, description)
}

use SettingsPage as P;

/// Every card and row Search settings knows of, page by page in the sidebar's order. A title here
/// is the title the page shows, word for word: it is how the row is found on its page.
const INDEX: &[Indexed] = &[
    // General
    card(
        P::General,
        "Connection",
        "Whether this app reaches the daemon.",
    ),
    row(
        P::General,
        "Connection",
        "Daemon",
        "The connection to otd and how quickly it answers.",
    ),
    row(
        P::General,
        "Connection",
        "Socket",
        "The socket the app reaches the daemon on.",
    ),
    card(
        P::General,
        "Search",
        "How search finds plans, tasks and chats.",
    ),
    row(
        P::General,
        "Search",
        "Mode",
        "How the last search was answered: by keyword or by meaning.",
    ),
    row(
        P::General,
        "Search",
        "Search model",
        "The embedding model that lets search find by meaning, and its download.",
    ),
    card(
        P::General,
        "Offline cache",
        "The copy of your data this app keeps for when the daemon is away.",
    ),
    row(
        P::General,
        "Offline cache",
        "Location",
        "Where the offline copy is kept.",
    ),
    row(
        P::General,
        "Offline cache",
        "Saved",
        "When the offline copy was last saved.",
    ),
    card(
        P::General,
        "Power",
        "Whether this Mac stays awake, and how much work runs in the background.",
    ),
    row(
        P::General,
        "Power",
        "Keep this Mac awake",
        "Stop idle sleep, display off and the lock screen while OpenThrottle runs, with caffeinate.",
    ),
    row(
        P::General,
        "Power",
        "Keep awake while agents work",
        "No idle sleep during chat turns, on mains or battery power. Closing the lid still sleeps.",
    ),
    row(
        P::General,
        "Power",
        "Background activity",
        "Performance, Balanced or Battery saver: how often background work runs, and when it pauses for battery, sleep or Low Power Mode.",
    ),
    card(P::General, "Loops", "How many loops run at once."),
    row(
        P::General,
        "Loops",
        "Loops at once",
        "A loop started beyond this waits for a slot. Lowering it lets running loops finish.",
    ),
    card(P::General, "Composer", "How the message box behaves."),
    row(
        P::General,
        "Composer",
        "Live Markdown",
        "Style Markdown as you type, continue lists and quotes.",
    ),
    row(
        P::General,
        "Composer",
        "Messages sent while the agent works",
        "Queue or steer a follow-up, and the keyboard shortcuts for queued messages.",
    ),
    // Appearance
    card(P::Appearance, "Color", "Colour scheme, themes and accent."),
    row(
        P::Appearance,
        "Color",
        "Color scheme",
        "Follow the system, or always use light or dark mode.",
    ),
    row(
        P::Appearance,
        "Color",
        "Theme",
        "The colors the app is drawn in, for light and for dark. Palette. Create, import, edit, duplicate, export or delete your own; T3 Code and VS Code themes too.",
    ),
    row(
        P::Appearance,
        "Color",
        "Change theme",
        "Try themes on the whole app before keeping one. Switch, preview, picker.",
    ),
    row(
        P::Appearance,
        "Color",
        "Create theme",
        "Your own theme: its colors, for light, dark or both. Custom theme editor.",
    ),
    row(
        P::Appearance,
        "Color",
        "Import theme",
        "From files or pasted JSON: OpenThrottle, T3 Code and VS Code themes.",
    ),
    row(
        P::Appearance,
        "Color",
        "Custom CSS",
        "A theme's own CSS, in the theme editor. Create or edit a theme to add it; a published theme's waits until you allow it. Style, stylesheet.",
    ),
    row(
        P::Appearance,
        "Color",
        "Background image",
        "A theme's picture behind the conversation, in the theme editor. Create or edit a theme to add it. Wallpaper.",
    ),
    row(
        P::Appearance,
        "Color",
        "Accent color",
        "Recolors active states and the focus ring.",
    ),
    card(P::Appearance, "Text", "Fonts and text size."),
    row(
        P::Appearance,
        "Text",
        "Interface font",
        "The font for text across the app.",
    ),
    row(
        P::Appearance,
        "Text",
        "Code font",
        "The font for code, paths and logs. Monospace.",
    ),
    row(
        P::Appearance,
        "Text",
        "Text size",
        "Scales text and the spacing around it. Zoom.",
    ),
    row(
        P::Appearance,
        "Text",
        "Render math",
        "Typeset formulas in replies and Markdown previews. LaTeX, TeX, equations.",
    ),
    card(P::Appearance, "Motion", "How the app moves."),
    row(
        P::Appearance,
        "Motion",
        "Panel animations",
        "How long the sidebar, details, split and terminal take to slide open and closed. Reduce motion, transitions, speed.",
    ),
    card(
        P::Appearance,
        "Screen sharing",
        "What others see of the app.",
    ),
    row(
        P::Appearance,
        "Screen sharing",
        "Broadcast mode (beta)",
        "Hides emails, IP addresses, keys, tokens, passwords and money amounts. Streaming, recording, presenting, privacy, redact, mask secrets.",
    ),
    card(
        P::Appearance,
        "Accessibility",
        "What a screen reader is told.",
    ),
    row(
        P::Appearance,
        "Accessibility",
        "Announcements",
        "How much of a thread a screen reader is told. VoiceOver.",
    ),
    card(
        P::Appearance,
        "Preview",
        "A sample of the interface and of code in your language.",
    ),
    // Terminal
    card(
        P::Terminal,
        "Shell",
        "The shell the integrated terminal runs.",
    ),
    row(
        P::Terminal,
        "Shell",
        "Shell",
        "The program the terminal starts. Empty uses your login shell.",
    ),
    row(
        P::Terminal,
        "Shell",
        "Arguments",
        "What the shell is started with.",
    ),
    card(
        P::Terminal,
        "Pages",
        "Where a page that a command opens goes.",
    ),
    row(
        P::Terminal,
        "Pages",
        "Pages that commands open",
        "The thread's browser or the computer's. BROWSER, open, links, sign-in.",
    ),
    card(P::Terminal, "Appearance", "How the terminal looks."),
    row(P::Terminal, "Appearance", "Font", "The terminal's font."),
    row(
        P::Terminal,
        "Appearance",
        "Size",
        "The terminal's text size.",
    ),
    row(P::Terminal, "Appearance", "Theme", "The terminal's colors."),
    // Dictation
    card(
        P::Dictation,
        "Dictation",
        "Speak into the composer instead of typing. Voice, microphone.",
    ),
    row(
        P::Dictation,
        "Dictation",
        "Speech model",
        "The on-device model dictation runs on, and its download.",
    ),
    row(
        P::Dictation,
        "Dictation",
        "Usage",
        "How much you have dictated.",
    ),
    // SnapShots
    card(
        P::SnapShots,
        "SnapShots",
        "Capture the window in front, in any app, into the draft. Screenshot, screen capture.",
    ),
    row(
        P::SnapShots,
        "SnapShots",
        "Turn on SnapShots",
        "Listen for the capture shortcut. While off, nothing listens to the keyboard.",
    ),
    row(
        P::SnapShots,
        "SnapShots",
        "Status",
        "Whether SnapShots are ready, and what is missing.",
    ),
    card(
        P::SnapShots,
        "Setup",
        "The macOS permissions SnapShots need.",
    ),
    row(
        P::SnapShots,
        "Setup",
        "Screen Recording",
        "The permission to take a window's picture.",
    ),
    row(
        P::SnapShots,
        "Setup",
        "Accessibility",
        "The permission to read a window's text.",
    ),
    card(
        P::SnapShots,
        "Shortcut",
        "The keys that capture a window. Hotkey, keybinding.",
    ),
    row(
        P::SnapShots,
        "Shortcut",
        "Capture shortcut",
        "The shortcut in use, and resetting it to both Shift keys.",
    ),
    row(
        P::SnapShots,
        "Shortcut",
        "Key pair",
        "Both Shift, Command, Control or Option keys, pressed together.",
    ),
    row(
        P::SnapShots,
        "Shortcut",
        "Key combination",
        "Record a chord of your own.",
    ),
    card(P::SnapShots, "App text", "The text of the captured window."),
    row(
        P::SnapShots,
        "App text",
        "Include app text",
        "Send the window's text with its picture. Accessibility tree; password fields are skipped.",
    ),
    card(
        P::SnapShots,
        "Capture feedback",
        "What you hear and see when a window is captured.",
    ),
    row(
        P::SnapShots,
        "Capture feedback",
        "Sound",
        "Play a sound at each capture.",
    ),
    row(
        P::SnapShots,
        "Capture feedback",
        "Flash",
        "Flash the captured window.",
    ),
    row(
        P::SnapShots,
        "Capture feedback",
        "Animation",
        "Move the picture into OpenThrottle. Reduce Motion turns it off.",
    ),
    card(P::SnapShots, "Try it", "A capture that goes in no draft."),
    row(
        P::SnapShots,
        "Try it",
        "Test capture",
        "Capture the window behind OpenThrottle and show it on this page.",
    ),
    // Agent CLIs
    card(
        P::AgentClis,
        "Turned on",
        "Turn an agent on or off for all repositories, a project or a repository. Disable, enable Claude Code, Codex.",
    ),
    card(
        P::AgentClis,
        "Installed",
        "The agent CLIs on this Mac: versions, logins and the account each one bills. Claude Code, Codex.",
    ),
    card(
        P::AgentClis,
        "Usage",
        "What OpenThrottle may read about each agent: transcripts, tokens, cost and limits.",
    ),
    row(
        P::AgentClis,
        "Usage",
        "Claude Code usage history",
        "Read its transcripts for the Usage page and skill calls. Consent, privacy.",
    ),
    row(
        P::AgentClis,
        "Usage",
        "Claude Code subscription limits",
        "Ask how much of the subscription is left. Consent, privacy, quota.",
    ),
    row(
        P::AgentClis,
        "Usage",
        "Codex usage history",
        "Read its transcripts for the Usage page and skill calls. Consent, privacy.",
    ),
    row(
        P::AgentClis,
        "Usage",
        "Codex subscription limits",
        "Ask how much of the subscription is left. Consent, privacy, quota.",
    ),
    card(
        P::AgentClis,
        "Usage sources",
        "HTTP endpoints that report quotas and limits. Add source, test, token, T3 Code, subscription.",
    ),
    card(
        P::AgentClis,
        "Extra PATH folders",
        "More folders agents are looked for in, and run with on their PATH.",
    ),
    row(
        P::AgentClis,
        "Extra PATH folders",
        "Add a folder",
        "Add a folder to the PATH agents run with.",
    ),
    // Models
    card(
        P::Models,
        "Background text",
        "What writes chat titles, branch names, commit messages and pull request text.",
    ),
    row(
        P::Models,
        "Background text",
        "Generator",
        "Off, automatic, an agent or an API provider.",
    ),
    row(
        P::Models,
        "Background text",
        "Agent",
        "The agent CLI that writes background text.",
    ),
    row(
        P::Models,
        "Background text",
        "Provider",
        "The API provider that writes background text, and its key.",
    ),
    row(
        P::Models,
        "Background text",
        "Title style",
        "How generated thread titles read, such as: start with the ticket number. A project can set its own.",
    ),
    card(
        P::Models,
        "Agent models",
        "Add a model an agent lacks, rename one, and set its context window.",
    ),
    card(
        P::Models,
        "Local models",
        "The local models endpoint the local agent runs on. Ollama, LM Studio.",
    ),
    row(
        P::Models,
        "Local models",
        "Server",
        "The URL of your local model server, and its key.",
    ),
    // MCP & Skills
    card(
        P::Mcp,
        "Your servers",
        "The MCP servers agent runs can use, and where each is on.",
    ),
    card(
        P::Mcp,
        "Add a server",
        "Add an MCP server from the catalog, by URL or by hand.",
    ),
    card(
        P::Mcp,
        "Skills",
        "The skills agent runs can use, and the ones you have hidden.",
    ),
    // Browser
    card(
        P::Browser,
        "Browser",
        "The signed-in browser profile agents use.",
    ),
    row(
        P::Browser,
        "Browser",
        "Browser profile",
        "Folder of the browser profile that holds your sign-ins.",
    ),
    row(
        P::Browser,
        "Browser",
        "Open links in",
        "OpenThrottle or your system browser for web links you click.",
    ),
    row(
        P::Browser,
        "Browser",
        "Allowed sites",
        "The sites the agents' browser may open.",
    ),
    row(
        P::Browser,
        "Browser",
        "Sign in",
        "Open the browser to sign in to sites agents use.",
    ),
    row(
        P::Browser,
        "Browser",
        "Clear profile",
        "Sign out of every site and delete the profile's data.",
    ),
    // Devices
    card(
        P::Devices,
        "Device tools",
        "Whether iOS Simulators, Android emulators and phones can be used here, and what to install. Xcode, Android SDK, adb.",
    ),
    row(
        P::Devices,
        "Device tools",
        "iOS Simulators",
        "Whether Xcode and a simulator are installed.",
    ),
    row(
        P::Devices,
        "Device tools",
        "Android emulators",
        "Whether the Android SDK, the emulator and a virtual device (AVD) are installed.",
    ),
    row(
        P::Devices,
        "Device tools",
        "Android devices",
        "Whether adb is installed, for a phone or tablet over USB or Wi-Fi.",
    ),
    card(
        P::Devices,
        "Versions",
        "Check versions of Xcode, simctl, adb, the emulator and OpenThrottle's device helpers, here and over SSH.",
    ),
    card(P::Devices, "Agents", "Whether agents may use your devices."),
    row(
        P::Devices,
        "Agents",
        "Agents can use devices",
        "Let agents see and control simulators, emulators and phones.",
    ),
    card(
        P::Devices,
        "Connect an Android device",
        "Plug in or pair a physical phone or tablet.",
    ),
    row(
        P::Devices,
        "Connect an Android device",
        "Over USB",
        "Turn on USB debugging in Developer options.",
    ),
    row(
        P::Devices,
        "Connect an Android device",
        "Over Wi-Fi",
        "Wireless debugging with adb pair and adb connect.",
    ),
    // Connected agents
    card(
        P::ConnectedAgents,
        "Connected",
        "Outside agents that use OpenThrottle through ot-mcp, and what each may do.",
    ),
    card(
        P::ConnectedAgents,
        "Connect an agent",
        "Set up an outside agent, such as Claude Code or Codex, with a token.",
    ),
    row(
        P::ConnectedAgents,
        "Connect an agent",
        "Agent",
        "The agent to connect.",
    ),
    row(
        P::ConnectedAgents,
        "Connect an agent",
        "Access",
        "What the agent may do: read only, or read and write.",
    ),
    // Worktrees
    card(
        P::Worktrees,
        "Creation",
        "Where worktrees are created and what they start from.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "Worktree location",
        "Folder where new worktrees are created.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "Repositories location",
        "Folder where new clones and projects are created.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "New threads start in",
        "The repository's checkout or a new worktree.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "Start from remote",
        "Fetch first, then branch from the base branch's remote copy.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "Submodules",
        "How new worktrees populate git submodules.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "Sparse checkout",
        "Give new worktrees only the files a pattern file in the repository matches.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "Fast worktree clone (beta)",
        "Fill new worktrees with a copy-on-write clone of a cached checkout. macOS only.",
    ),
    row(
        P::Worktrees,
        "Creation",
        "Prepare worktrees while you type (beta)",
        "Start making a new thread's worktree before its first message is sent.",
    ),
    card(P::Worktrees, "Branches", "How worktree branches are named."),
    row(
        P::Worktrees,
        "Branches",
        "Worktree branch naming",
        "Generate branch names from the first message, with a semantic prefix (feat, fix) or by your own custom instructions, or use a static prefix.",
    ),
    row(
        P::Worktrees,
        "Branches",
        "Branch prefix",
        "The prefix worktree branch names start with.",
    ),
    card(
        P::Worktrees,
        "Cleanup",
        "When worktrees OpenThrottle created are removed.",
    ),
    row(
        P::Worktrees,
        "Cleanup",
        "Delete worktrees with deleted plans or threads",
        "Remove worktrees no plan or thread uses any more.",
    ),
    row(
        P::Worktrees,
        "Cleanup",
        "Delete merged worktrees",
        "Remove worktrees whose pull request is merged.",
    ),
    row(
        P::Worktrees,
        "Cleanup",
        "Delete inactive worktrees",
        "Remove worktrees nothing has touched for a number of days.",
    ),
    row(
        P::Worktrees,
        "Cleanup",
        "Also delete merged branches",
        "Delete a removed worktree's branch when it is proven merged.",
    ),
    row(
        P::Worktrees,
        "Cleanup",
        "Dry run",
        "Report what cleanup would remove without removing anything.",
    ),
    card(
        P::Worktrees,
        "Recent cleanup",
        "What cleanup removed or kept, and why.",
    ),
    card(
        P::Worktrees,
        "Worktree commands",
        "Commands a repository runs when a worktree is created or removed.",
    ),
    row(
        P::Worktrees,
        "Worktree commands",
        "Create command",
        "Runs after a worktree is created, such as installing dependencies.",
    ),
    row(
        P::Worktrees,
        "Worktree commands",
        "Remove command",
        "Runs before a worktree is removed.",
    ),
    // Source control
    card(
        P::SourceControl,
        "Version control",
        "The version control systems on this Mac. Git, jj.",
    ),
    card(
        P::SourceControl,
        "Forges",
        "Where pull requests are opened, and the logins for each. GitHub, GitLab, Bitbucket.",
    ),
    card(
        P::SourceControl,
        "Pull requests",
        "Defaults for the pull requests agents open.",
    ),
    row(
        P::SourceControl,
        "Pull requests",
        "Remote",
        "The git remote branches are pushed to.",
    ),
    row(
        P::SourceControl,
        "Pull requests",
        "Open pull requests as drafts",
        "New pull requests start as drafts.",
    ),
    row(
        P::SourceControl,
        "Pull requests",
        "Base branch",
        "The branch pull requests target.",
    ),
    card(
        P::SourceControl,
        "Default branch",
        "Keep the checkouts on this machine up to date. Fetch, fast-forward.",
    ),
    row(
        P::SourceControl,
        "Default branch",
        "Automatically pull the default branch",
        "Fetch and fast-forward a clean checkout every 15 minutes.",
    ),
    card(
        P::SourceControl,
        "Host mappings",
        "Which forge a self-hosted remote's host belongs to.",
    ),
    // Issues
    card(
        P::Issues,
        "Tracker",
        "Where a repository's issues are read from and filed.",
    ),
    row(
        P::Issues,
        "Tracker",
        "Issue tracker",
        "Where issues are read from and filed: the forge, Linear or Jira.",
    ),
    card(
        P::Permissions,
        "New threads",
        "What a new thread may do without asking, for all repositories or one.",
    ),
    row(
        P::Permissions,
        "New threads",
        "Default permission mode",
        "Supervised, auto-accept edits, auto or full access for a new thread.",
    ),
    card(
        P::Issues,
        "Linear",
        "Your Linear API key and the team issues come from.",
    ),
    row(P::Issues, "Linear", "API key", "A personal Linear API key."),
    row(
        P::Issues,
        "Linear",
        "Team",
        "Issues are listed from this team and filed in it.",
    ),
    card(
        P::Issues,
        "Jira",
        "Your Jira Cloud site, login and project.",
    ),
    row(P::Issues, "Jira", "Site", "Your Jira Cloud site."),
    row(
        P::Issues,
        "Jira",
        "Login",
        "The email and API token of your Atlassian account.",
    ),
    row(
        P::Issues,
        "Jira",
        "Project",
        "Issues are listed from this project and filed in it.",
    ),
    // Automations
    card(
        P::Automations,
        "Wake",
        "Wake this Mac from sleep for scheduled runs.",
    ),
    card(
        P::Automations,
        "Overall limit",
        "How many automations run at the same time.",
    ),
    row(
        P::Automations,
        "Overall limit",
        "Run at most N automations at once",
        "Extra runs wait their turn. Run now ignores the limit.",
    ),
    card(
        P::Automations,
        "Notifications",
        "Notify about automation runs: failures only, or every run.",
    ),
    card(
        P::Automations,
        "Automations",
        "The worktrees automation runs left behind, and pruning their branches.",
    ),
    // Import
    card(
        P::Import,
        "Past sessions",
        "Bring Claude Code, Codex and Pi sessions in as chats you can search and resume.",
    ),
    row(
        P::Import,
        "Past sessions",
        "Import past sessions",
        "Pick the repositories whose sessions to import; busy ones are pre-selected.",
    ),
    // Threads
    card(
        P::Threads,
        "New threads",
        "The agent, model and effort new threads start on.",
    ),
    row(
        P::Threads,
        "New threads",
        "Default agent",
        "The agent a new thread starts on, for a project or a repository.",
    ),
    card(
        P::Threads,
        "Usage limits",
        "What a thread does after an agent's usage limit stops it.",
    ),
    row(
        P::Threads,
        "Usage limits",
        "Resume threads automatically when a usage limit resets",
        "Carry on a stopped thread a minute after the limit resets, without asking.",
    ),
    row(
        P::Threads,
        "Usage limits",
        "Continue threads after a restart",
        "Carry on a turn that was cut off when otd stopped, crashed or updated.",
    ),
    // Paired devices
    card(
        P::PairedDevices,
        "Phone access",
        "Let phones on your network reach this Mac.",
    ),
    row(
        P::PairedDevices,
        "Phone access",
        "Let phones reach this Mac",
        "Turn phone access on or off.",
    ),
    row(
        P::PairedDevices,
        "Phone access",
        "A pairing code points at",
        "The address a phone is told to reach this Mac at.",
    ),
    row(
        P::PairedDevices,
        "Phone access",
        "Certificate",
        "The fingerprint phones check this Mac by.",
    ),
    card(
        P::PairedDevices,
        "Addresses",
        "The addresses phones reach this Mac on.",
    ),
    row(
        P::PairedDevices,
        "Addresses",
        "Listen on",
        "The addresses the daemon listens on for phones.",
    ),
    row(
        P::PairedDevices,
        "Addresses",
        "Tell phones to use",
        "The addresses a pairing code gives phones.",
    ),
    card(
        P::PairedDevices,
        "Paired devices",
        "The phones you have paired, and revoking one.",
    ),
    row(
        P::PairedDevices,
        "Paired devices",
        "Pair a phone",
        "Show a one-time code to pair a phone. QR code.",
    ),
    // Machines
    card(
        P::Machines,
        "Linked machines",
        "The computers this one is linked to, and removing one.",
    ),
    card(
        P::Machines,
        "Link a machine",
        "Link another computer by its pairing code or a short code.",
    ),
    row(
        P::Machines,
        "Link a machine",
        "With its pairing code",
        "Paste the pairing code another computer shows to link it.",
    ),
    row(
        P::Machines,
        "Link a machine",
        "With a short code",
        "Ask another computer to let this one in, and check the code on its screen.",
    ),
    // Secrets
    card(
        P::Secrets,
        "Status",
        "Whether 1Password references can be read, and what to do when not. op, CLI.",
    ),
    card(
        P::Secrets,
        "1Password sign-in",
        "Desktop app, service account or Connect server. Headless, token, account.",
    ),
    card(
        P::Secrets,
        "Credentials that use a reference",
        "Each API key, login and MCP secret saved as an op:// reference.",
    ),
    // Storage
    card(
        P::Storage,
        "Storage",
        "How much disk the database, snapshots, attachments, logs, recordings and automation-run worktrees take.",
    ),
    card(
        P::Storage,
        "Kept files",
        "How long daemon logs and Browser pane recordings are kept before they are deleted.",
    ),
    row(
        P::Storage,
        "Kept files",
        "Keep logs for",
        "How many days of daemon log and trace files are kept. Retention.",
    ),
    row(
        P::Storage,
        "Kept files",
        "Delete old recordings",
        "How many days screen recordings are kept, or forever. Captures, retention.",
    ),
    card(
        P::Storage,
        "Reclaim",
        "Shrink the database: prune old events, fold the write-ahead log in and compact the file.",
    ),
    // Updates
    card(
        P::Updates,
        "Updates",
        "The version you run, the Stable or Nightly track, checking for updates and installing one.",
    ),
    // Open source licences
    card(
        P::Licenses,
        "Components",
        "Every crate and bundled component, filtered by name or licence such as MIT or Apache.",
    ),
    // Diagnostics
    card(
        P::Diagnostics,
        "Privacy",
        "No usage data, crash reports or logs are sent to OpenThrottle's makers. Telemetry opt-out.",
    ),
    card(
        P::Diagnostics,
        "Resources",
        "CPU and memory of this computer over the last hour, six hours or day.",
    ),
    card(
        P::Diagnostics,
        "Processes",
        "What OpenThrottle is running: agents, terminals, the browser and device tools. Stop one.",
    ),
    card(
        P::Diagnostics,
        "Recent failures",
        "Errors, warnings and failed spans, grouped.",
    ),
    card(
        P::Diagnostics,
        "Logs",
        "The daemon's log, live: filter by level or text, pause, copy, show in Finder.",
    ),
    card(
        P::Diagnostics,
        "Traces",
        "Latency and failure rates by kind of work, and the slowest spans. Performance.",
    ),
    card(
        P::Diagnostics,
        "OpenTelemetry export",
        "Send traces to your own OTLP receiver. Address, endpoint, telemetry. Nothing is sent to us.",
    ),
    card(
        P::Diagnostics,
        "Agent feedback",
        "Reports agents wrote about OpenThrottle: file or don't send. Off, when I ask, or also on problems. GitHub issue.",
    ),
];

/// The key a settings card or row is found by on its page: `setting-` and its title, lower case,
/// with every run of other characters as one `-`. The UI puts it on the row as `data-setting`.
#[must_use]
pub fn setting_key(title: &str) -> String {
    let mut key = String::from("setting");
    let mut gap = true;
    for c in title.chars() {
        if c.is_alphanumeric() {
            if gap {
                key.push('-');
            }
            key.extend(c.to_lowercase());
            gap = false;
        } else {
            gap = true;
        }
    }
    key
}

/// One result of Search settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSearchHit {
    /// The page it is on, or that it is.
    pub page: SettingsPage,
    /// What the result shows: the row's, card's or page's title.
    pub title: String,
    /// Where it is, under the title: "Worktrees › Cleanup", or the page's group for a page.
    pub location: String,
    /// The row's description, or the page's one line; for a tooltip.
    pub description: String,
    /// The row's [`setting_key`]; `None` for a page, which opens at its top.
    pub key: Option<String>,
}

/// Words a page is still found by after its name changed: Automations was "Scheduled runs" before
/// plan 73054dd5.
const fn former_words(page: SettingsPage) -> &'static str {
    match page {
        P::Automations => "schedule schedules scheduled runs",
        _ => "",
    }
}

/// Search settings for `query`, best first (see the module docs). A blank query has no results:
/// the sidebar lists the pages instead.
#[must_use]
pub fn search_settings(query: &str) -> Vec<SettingsSearchHit> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let pages = SettingsPage::ALL.into_iter().map(|page| {
        (
            page,
            None,
            page.label(),
            page.group().label(),
            page.description(),
            former_words(page),
        )
    });
    let rows = INDEX.iter().map(|entry| {
        (
            entry.page,
            Some(entry.card),
            entry.title,
            entry.page.label(),
            entry.description,
            "",
        )
    });
    // The pages in their order, each followed by its rows: a page before what is on it.
    let mut candidates: Vec<_> = pages.chain(rows).collect();
    candidates.sort_by_key(|(page, card, ..)| {
        let order = SettingsPage::ALL.iter().position(|p| p == page);
        (order, card.is_some())
    });
    let mut hits: Vec<(u8, SettingsSearchHit)> = candidates
        .into_iter()
        .filter_map(|(page, card, title, place, description, former)| {
            let lower_title = title.to_lowercase();
            let haystack = format!(
                "{lower_title} {} {} {} {former}",
                card.unwrap_or_default().to_lowercase(),
                place.to_lowercase(),
                description.to_lowercase()
            );
            if !words.iter().all(|word| haystack.contains(word)) {
                return None;
            }
            let rank = if lower_title.starts_with(&query) {
                0
            } else if lower_title
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word.starts_with(&query))
            {
                1
            } else if words.iter().all(|word| lower_title.contains(word)) {
                2
            } else {
                3
            };
            let location = match card {
                None => place.to_owned(),
                Some("") => place.to_owned(),
                Some(card) => format!("{place} › {card}"),
            };
            Some((
                rank,
                SettingsSearchHit {
                    page,
                    title: title.to_owned(),
                    location,
                    description: description.to_owned(),
                    key: card.map(|_| setting_key(title)),
                },
            ))
        })
        .collect();
    // Stable: equal ranks keep the page order.
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().map(|(_, hit)| hit).collect()
}

/// What the sidebar says when `query` finds nothing.
#[must_use]
pub fn no_settings_match(query: &str) -> String {
    format!("No settings match “{}”.", query.trim())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn titles(hits: &[SettingsSearchHit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.title.as_str()).collect()
    }

    #[test]
    fn a_blank_query_finds_nothing() {
        assert!(search_settings("").is_empty());
        assert!(search_settings("   ").is_empty());
    }

    #[test]
    fn keys_are_the_title_in_lower_case_words() {
        assert_eq!(setting_key("Loops at once"), "setting-loops-at-once");
        assert_eq!(
            setting_key("  MCP & Skills "),
            "setting-mcp-skills",
            "runs of other characters are one dash, none at the ends"
        );
        assert_eq!(
            setting_key("Worktree's  location"),
            "setting-worktree-s-location"
        );
    }

    #[test]
    fn a_row_title_finds_the_row_on_its_page_with_its_key() {
        let hits = search_settings("dry run");
        let hit = hits.first().expect("a hit");
        assert_eq!(hit.page, SettingsPage::Worktrees);
        assert_eq!(hit.title, "Dry run");
        assert_eq!(hit.location, "Worktrees › Cleanup");
        assert_eq!(hit.key.as_deref(), Some("setting-dry-run"));
    }

    #[test]
    fn the_automations_page_is_still_found_by_its_old_name() {
        for query in ["schedule", "schedules", "scheduled runs"] {
            let hits = search_settings(query);
            assert!(
                hits.iter()
                    .any(|hit| hit.page == SettingsPage::Automations && hit.key.is_none()),
                "{query}: {hits:?}"
            );
        }
    }

    #[test]
    fn the_appearance_features_are_found_by_name() {
        for (query, title) in [
            ("math", "Render math"),
            ("panel animations", "Panel animations"),
            ("broadcast mode", "Broadcast mode (beta)"),
            ("import theme", "Import theme"),
            ("custom css", "Custom CSS"),
            ("create theme", "Create theme"),
            ("background image", "Background image"),
            ("change theme", "Change theme"),
        ] {
            let hits = search_settings(query);
            let hit = hits.first().expect(query);
            assert_eq!(
                (hit.title.as_str(), hit.page),
                (title, SettingsPage::Appearance),
                "{query}"
            );
        }
    }

    #[test]
    fn a_page_is_a_hit_that_opens_at_the_top() {
        let hits = search_settings("devices");
        let hit = hits.first().expect("a hit");
        assert_eq!(
            (hit.page, hit.key.as_deref(), hit.location.as_str()),
            (SettingsPage::Devices, None, "Agents")
        );
    }

    #[test]
    fn descriptions_match_and_rank_after_titles() {
        // "submodules" is a title; "git" is only in descriptions.
        let hits = search_settings("submodules");
        assert_eq!(titles(&hits).first(), Some(&"Submodules"));
        let hits = search_settings("pull request");
        let first_description_only = hits
            .iter()
            .position(|hit| !hit.title.to_lowercase().contains("pull request"))
            .expect("some match on their description only");
        assert!(
            hits[..first_description_only]
                .iter()
                .all(|hit| hit.title.to_lowercase().contains("pull request")),
            "title matches come first: {:?}",
            titles(&hits)
        );
        assert!(titles(&hits).contains(&"Delete merged worktrees"));
    }

    #[test]
    fn every_word_must_match_in_any_order_and_case() {
        let hits = search_settings("MERGED delete");
        let found = titles(&hits);
        assert!(found.contains(&"Delete merged worktrees"));
        assert!(found.contains(&"Also delete merged branches"));
        assert!(!found.contains(&"Dry run"));
    }

    #[test]
    fn the_title_starting_with_the_query_ranks_first() {
        let hits = search_settings("theme");
        assert_eq!(titles(&hits).first(), Some(&"Theme"));
        let hits = search_settings("font");
        assert_eq!(titles(&hits).first(), Some(&"Font"));
        let next: Vec<&str> = titles(&hits)[1..3].to_vec();
        assert!(next.contains(&"Interface font") && next.contains(&"Code font"));
    }

    #[test]
    fn equal_ranks_keep_the_page_order() {
        let hits = search_settings("location");
        let pages: Vec<usize> = hits
            .iter()
            .filter(|hit| hit.title.to_lowercase().starts_with("location"))
            .chain(hits.iter().filter(|hit| hit.title.ends_with("location")))
            .map(|hit| {
                SettingsPage::ALL
                    .iter()
                    .position(|p| *p == hit.page)
                    .unwrap_or_default()
            })
            .collect();
        assert!(pages.windows(2).all(|w| w[0] <= w[1]), "{pages:?}");
    }

    #[test]
    fn moved_rows_are_found_on_their_new_pages() {
        for (query, page) in [
            ("speech model", SettingsPage::Dictation),
            ("allowed sites", SettingsPage::Browser),
            ("local models", SettingsPage::Models),
            ("wake", SettingsPage::Automations),
            ("shell", SettingsPage::Terminal),
        ] {
            let hits = search_settings(query);
            assert_eq!(
                hits.first().map(|hit| hit.page),
                Some(page),
                "{query}: {:?}",
                titles(&hits)
            );
        }
    }

    #[test]
    fn keep_awake_is_found_by_what_it_stops() {
        for query in ["awake", "sleep", "lock", "caffeinate"] {
            assert!(
                search_settings(query).iter().any(|hit| {
                    hit.page == SettingsPage::General && hit.title == "Keep this Mac awake"
                }),
                "{query}"
            );
        }
    }

    #[test]
    fn the_power_settings_are_found_by_battery_and_sleep() {
        for query in ["battery", "sleep"] {
            let hits = search_settings(query);
            for title in ["Background activity", "Keep awake while agents work"] {
                assert!(
                    hits.iter()
                        .any(|hit| hit.page == SettingsPage::General && hit.title == title),
                    "{query}: {:?}",
                    titles(&hits)
                );
            }
        }
    }

    #[test]
    fn nothing_matches_a_query_in_no_title_or_description() {
        assert!(search_settings("no such setting zzz").is_empty());
        assert_eq!(no_settings_match("  zzz "), "No settings match “zzz”.");
    }

    #[test]
    fn the_index_has_no_repeats_and_every_row_sits_in_a_card_on_its_page() {
        let mut seen = HashSet::new();
        for entry in INDEX {
            assert!(
                seen.insert((
                    entry.page,
                    setting_key(entry.card),
                    setting_key(entry.title)
                )),
                "{} › {} › {} twice",
                entry.page.label(),
                entry.card,
                entry.title
            );
            assert!(!entry.title.is_empty() && !entry.description.is_empty());
            if !entry.card.is_empty() {
                assert!(
                    INDEX.iter().any(|c| c.page == entry.page
                        && c.card.is_empty()
                        && c.title == entry.card),
                    "{} has no card {}",
                    entry.page.label(),
                    entry.card
                );
            }
        }
        for page in SettingsPage::ALL {
            assert!(
                INDEX.iter().any(|entry| entry.page == page),
                "{} has nothing to find",
                page.label()
            );
        }
    }
}
