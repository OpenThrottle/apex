//! `cargo xtask check-boundaries`: the crate dependency rules, read from `cargo metadata`.
//!
//! Two rules:
//! 1. **Direction.** Each workspace crate may depend only on the crates [`LAYERS`] lists for it and,
//!    transitively, on what those may depend on. So `ot-loop` may use `ot-domain`, but `ot-client`
//!    may never use `ot-store`. A crate missing from the table is itself a violation: adding a crate
//!    means deciding where it sits.
//! 2. **UI-free core.** No crate in [`UI_FREE`] may reach a UI framework, directly or transitively
//!    (keep-the-door-open rule 1, ADR-08), so the screen models stay portable across Dioxus and
//!    SwiftUI.
//!
//! Dev-dependencies are ignored: a test may use whatever helps it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use anyhow::bail;
use cargo_metadata::DependencyKind;

use crate::workspace;

/// Each workspace crate, and the crates it may depend on directly. The rest of what it may use is
/// the transitive closure. Mirrors the dependency direction in AGENTS.md § Layout:
/// `domain ← api ← {store, jobs, search, agents} ← {loop, chat} ← service ← daemon`,
/// `api ← client ← app-core ← ui ← app`, `ffi ← {app-core, client}`.
pub(crate) const LAYERS: &[(&str, &[&str])] = &[
    ("ot-domain", &[]),
    // What differs between operating systems (plan 01a291c5): the home folder, owner-only files and
    // process groups. A leaf on `std` alone, so any crate may use it.
    ("ot-platform", &[]),
    // Markdown parsing (ADR-23): a leaf, so app-core, ui, ffi, search and cli can all use it.
    ("ot-markdown", &[]),
    // Chart geometry (plan ed3dae8b): a leaf like ot-markdown; app-core builds, both UIs draw.
    ("ot-charts", &[]),
    // The toast queue with injected time (plan f0d67eeb): a leaf; app-core builds, both UIs draw.
    ("ot-toast", &[]),
    // What an attachment's preview shows (plan 01a29437): CSV, ZIP listing, PDF pages. No UI.
    ("ot-preview", &["ot-markdown"]),
    // What a dropped file is, judged by its bytes (plan 01a27336): sniffing, classifying, which file of
    // several. No UI framework; decoding sits behind the `decode` feature that only ot-ui turns on.
    ("ot-file-drop", &["ot-domain"]),
    // The command palette's catalogue, scoring and ranking (plan e563d222): pure client-side logic.
    ("ot-commander", &["ot-domain"]),
    // Automation rules (plan 9be2c046): the next fire of an automation spec and its validation. Pure.
    ("ot-automation", &["ot-domain"]),
    // The unattended-run guard (plan 01a28f12): one driver-neutral rule set and matcher for secret
    // reads and destructive commands. A leaf; each driver's form of it lives in ot-agents.
    ("ot-guard", &[]),
    // Running git, creating worktrees and reading `.openthrottle/` files, shared by ot-loop and
    // ot-chat. `ot-domain` for how a site entry is normalized (plan 01a2631d), `ot-automation` for
    // the allowed-command rules a verify command is checked by (plan 01a26879).
    ("ot-git", &["ot-platform", "ot-domain", "ot-automation"]),
    // What an agent needs to triage a problem with OpenThrottle (plan 01a2c5bb): the masked report, the
    // playbook and the source. otd and `ot triage` share it, so it needs no daemon.
    ("ot-triage", &["ot-platform", "ot-domain", "ot-git"]),
    // The OAuth client otd signs in to MCP servers with (plan c95247a4): HTTP, no internal deps.
    ("ot-oauth", &[]),
    // Waking the Mac for an automation run and keeping it awake mid-run (plan 9be2c046): a leaf; the
    // only crate with IOKit FFI.
    ("ot-power", &["ot-platform"]),
    // macOS privacy permissions: Screen Recording for otd and the app (plan 01a272da), Accessibility for
    // the app (plan 01a2bf4e). A leaf with the CoreGraphics and accessibility FFI.
    ("ot-permissions", &[]),
    // A daemon-hosted PTY terminal with bounded scrollback (plan 69db36ec): the caller builds the
    // environment, so it reads no config. `ot-platform` ends its processes and names its shell.
    ("ot-terminal", &["ot-platform"]),
    // SSH hosts (plan 01a2a1cb, R9): the system `ssh` with the user's config, a ControlMaster per
    // host, a managed otd runtime and a loopback forward to it. A leaf: it runs `ssh` and nothing
    // of OpenThrottle's; the caller shows the first sign-in in an ot-terminal terminal.
    ("ot-ssh", &["ot-platform"]),
    // The relay's wire format and a splice's caps (plan 01a2a1cb, R2): framing and bookkeeping, no IO and
    // no crypto. The Worker, otd and the tests share it, so it uses no workspace crate.
    ("ot-relay-wire", &[]),
    // The webhook relay's wire types, signed requests, sealed box and mailbox logic behind a storage
    // trait (plan 01a2a1b8, W3): no IO, no clock. Shared by the Worker, otd and the tests.
    ("ot-webhook-wire", &["ot-relay-wire"]),
    // Webhook intake as pure functions (plan 01a2a1b8, W8): the HMAC check and the safe prompt.
    ("ot-webhook", &["ot-domain"]),
    // The dedicated browser profile (plan 01a25310): finds an installed Chromium-family browser and owns
    // the one process per profile folder. A leaf; it never reads the profile's cookies or tokens.
    ("ot-browser", &["ot-platform"]),
    // A one-time import of sign-ins (plan 01a27bad): reads the cookies of the user's own browsers,
    // only when asked and only for the sites asked for. A leaf; it never reads OT's own profiles.
    ("ot-cookie-import", &["ot-platform"]),
    // iOS Simulators, Android emulators and phones (plan 01a2a1bd): drives `simctl`, `emulator` and `adb`.
    // Every client reaches devices through `otd`. `ot-ssh` runs the tools of another machine.
    ("ot-devices", &["ot-platform", "ot-ssh"]),
    ("ot-api", &["ot-platform", "ot-domain"]),
    // Host readings (plan 01a2a1c2): memory, CPU, load and disks on `sysinfo`; uses ot-api's types.
    ("ot-host", &["ot-api"]),
    // The updater (plan 01a2a1c2): reads a track's release feed, verifies and downloads an update. No
    // install logic; the caller passes the HTTP client.
    ("ot-update", &["ot-api"]),
    ("ot-store", &["ot-api", "ot-automation"]),
    ("ot-jobs", &["ot-api"]),
    ("ot-search", &["ot-api", "ot-markdown"]),
    // The v1 importer (ADR-18) writes the SQLite file and its search index directly; retired at
    // cutover. Only `ot` may use it. It asks git whether each primary checkout is one.
    (
        "ot-import",
        &["ot-store", "ot-search", "ot-automation", "ot-git"],
    ),
    // Past sessions of the user's agents as chats (plan 01a29eb2): one reader per agent behind a
    // trait, one shared writer. Read-only on the agents' files; `service` uses it.
    ("ot-session-import", &["ot-platform", "ot-store", "ot-git"]),
    // `ot-automation` for the allowed-command rules a driver's widened native form must pass too
    // (plan 01a2804e).
    // `ot-guard` for each driver's form of the guard's rules (plan 01a28f12).
    (
        "ot-agents",
        &["ot-platform", "ot-api", "ot-automation", "ot-guard"],
    ),
    // A folder's paths for `@` mentions: walked with .gitignore, fuzzy-matched, kept live by a watcher.
    ("ot-file-index", &["ot-platform", "ot-api"]),
    // Background text generation (plan 01a23a7f): titles, branch names, commit and PR text.
    ("ot-textgen", &["ot-agents", "ot-git", "ot-oauth"]),
    (
        "ot-loop",
        &[
            "ot-platform",
            "ot-store",
            "ot-jobs",
            "ot-search",
            "ot-agents",
            // The guard's matcher, which answers an asking driver's requests (plan 01a28f12).
            "ot-guard",
            "ot-git",
            "ot-textgen",
            // The Screen Recording fix text its refusal shares with `ot doctor` (plan 01a26879).
            "ot-permissions",
        ],
    ),
    // Chat turns (ADR-24): a sibling of ot-loop, never on it.
    (
        "ot-chat",
        &[
            "ot-platform",
            // Scaling an image down before a driver gets it (plan 01a29437).
            "ot-file-drop",
            "ot-store",
            "ot-jobs",
            "ot-agents",
            "ot-git",
            "ot-automation",
            "ot-textgen",
        ],
    ),
    // Issue trackers (plan 01a2344c): the forges' issues through ot-loop's forge registry and CLIs,
    // and Linear and Jira Cloud over HTTP.
    ("ot-issues", &["ot-platform", "ot-loop"]),
    // Agent usage from local transcripts (plan ed3dae8b): a sibling of ot-loop and ot-chat.
    (
        "ot-usage",
        &["ot-platform", "ot-store", "ot-jobs", "ot-agents"],
    ),
    (
        "ot-service",
        &[
            "ot-platform",
            "ot-loop",
            "ot-chat",
            "ot-usage",
            "ot-oauth",
            "ot-power",
            "ot-host",
            "ot-update",
            "ot-permissions",
            "ot-file-index",
            "ot-terminal",
            // The themes otd publishes (plan 01a2c5ba): the file format, pure functions.
            "ot-themes",
            "ot-ssh",
            // The relay route: framing and caps shared with the Worker (plan 01a2a1cb, R2).
            "ot-relay-wire",
            // The webhook relay client: signed requests and the sealed box (plan 01a2a1b8, W4 to W6).
            "ot-webhook-wire",
            // Signature check and prompt rendering for a webhook delivery (plan 01a2a1b8, W8).
            "ot-webhook",
            "ot-browser",
            "ot-cookie-import",
            "ot-devices",
            "ot-issues",
            "ot-session-import",
            "ot-triage",
            // Linking another machine: the pairing exchange and the route connector (plan 01a2a1cb, R11).
            "ot-client",
        ],
    ),
    ("otd", &["ot-platform", "ot-service"]),
    // `ot-ssh` for the `ssh` route kind: the connector opens the host's forward (plan 01a2a1cb, R9).
    ("ot-client", &["ot-platform", "ot-api", "ot-ssh"]),
    (
        "ot-app-core",
        &[
            "ot-platform",
            "ot-client",
            "ot-commander",
            "ot-markdown",
            "ot-charts",
            "ot-toast",
            "ot-file-drop",
            "ot-preview",
            // The sandboxed HTML surface injects the tokens as CSS (plan 01a2344c).
            "ot-design-tokens",
            "ot-themes",
        ],
    ),
    ("ot-design-tokens", &[]),
    // The theme file format (plan 01a2c5ba): parse, write and derive a theme. Pure, no I/O.
    ("ot-themes", &["ot-design-tokens"]),
    (
        "ot-ui",
        &[
            "ot-app-core",
            "ot-client",
            "ot-design-tokens",
            "ot-file-drop",
        ],
    ),
    // SnapShots (plan 01a2bf4e): the macOS engine behind app-core's `SnapShotEngine`, with the window list
    // and ScreenCaptureKit FFI. Only the app uses it.
    // It reads and asks for the app's own permissions through ot-permissions.
    ("ot-snap-shot", &["ot-app-core", "ot-permissions"]),
    // ot-permissions: the app runs itself to read a permission, as otd does.
    (
        "ot-app",
        &["ot-platform", "ot-ui", "ot-snap-shot", "ot-permissions"],
    ),
    ("ot-ffi", &["ot-app-core", "ot-client", "ot-design-tokens"]),
    // Runs over the built ot-ffi library, and links none of it.
    ("ot-ffi-bindgen", &[]),
    // `ot-mcp --browser` drives the browser over DevTools (plan 01a25310): the `cdp` client of ot-browser.
    // `check_visual` renders a visual in app-core's sandbox document, as the apps show it (plan 01a2344c).
    (
        "ot-mcp",
        &["ot-platform", "ot-client", "ot-browser", "ot-app-core"],
    ),
    // `ot doctor` names the same Screen Recording fix as the loop's refusal (plan 01a26879).
    (
        "ot",
        &[
            "ot-platform",
            "ot-client",
            "ot-import",
            "ot-session-import",
            "ot-permissions",
            "ot-guard",
            // `ot theme` reads a theme file and lists the built-in ones (plan 01a2c5ba).
            "ot-themes",
            "ot-triage",
        ],
    ),
    (
        "xtask",
        &["ot-platform", "ot-design-tokens", "xtask-commit-lint"],
    ),
    // The commit message lint: std alone, so the commit-msg hook builds it in about a second.
    ("xtask-commit-lint", &[]),
];

/// Crates that must never reach a UI framework, even transitively.
pub(crate) const UI_FREE: &[&str] = &["ot-app-core", "ot-commander"];

/// UI framework crates. A package matches when its name equals an entry or starts with
/// `<entry>-` (so `dioxus` also catches `dioxus-desktop`).
pub(crate) const UI_FRAMEWORKS: &[&str] = &[
    "cacao",
    "dioxus",
    "eframe",
    "egui",
    "gpui",
    "gtk",
    "gtk4",
    "iced",
    "leptos",
    "objc2-app-kit",
    "objc2-ui-kit",
    "relm4",
    "slint",
    "sycamore",
    "tao",
    "tauri",
    "winit",
    "wry",
    "yew",
];

/// The dependency graph, by package name, without dev-dependencies.
#[derive(Debug, Default)]
pub(crate) struct Graph {
    pub(crate) workspace: BTreeSet<String>,
    pub(crate) deps: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Violation {
    Unlisted { krate: String },
    Forbidden { from: String, to: String },
    UiFramework { krate: String, framework: String },
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unlisted { krate } => write!(
                f,
                "{krate} is not in the boundary table: add it to LAYERS in xtask/src/boundaries.rs"
            ),
            Self::Forbidden { from, to } => {
                write!(f, "{from} may not depend on {to} (see AGENTS.md § Layout)")
            }
            Self::UiFramework { krate, framework } => write!(
                f,
                "{krate} must stay UI-framework-free, but reaches {framework} (ADR-08)"
            ),
        }
    }
}

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let graph = graph_from_metadata(&workspace::metadata(root)?);
    let violations = check(&graph);
    if violations.is_empty() {
        println!(
            "check-boundaries: {} crates, no violations",
            graph.workspace.len()
        );
        return Ok(());
    }
    for violation in &violations {
        eprintln!("error: {violation}");
    }
    bail!("check-boundaries: {} violation(s)", violations.len())
}

fn graph_from_metadata(metadata: &cargo_metadata::Metadata) -> Graph {
    let name_of = |id: &cargo_metadata::PackageId| metadata[id].name.to_string();
    let mut graph = Graph {
        workspace: metadata.workspace_members.iter().map(name_of).collect(),
        ..Graph::default()
    };
    let Some(resolve) = &metadata.resolve else {
        return graph;
    };
    for node in &resolve.nodes {
        let deps = node
            .deps
            .iter()
            .filter(|dep| {
                dep.dep_kinds
                    .iter()
                    .any(|info| info.kind != DependencyKind::Development)
            })
            .map(|dep| name_of(&dep.pkg));
        graph
            .deps
            .entry(name_of(&node.id))
            .or_default()
            .extend(deps);
    }
    graph
}

pub(crate) fn check(graph: &Graph) -> Vec<Violation> {
    let layers: BTreeMap<&str, &[&str]> = LAYERS.iter().copied().collect();
    let mut violations = Vec::new();
    for krate in &graph.workspace {
        if !layers.contains_key(krate.as_str()) {
            violations.push(Violation::Unlisted {
                krate: krate.clone(),
            });
            continue;
        }
        let allowed = allowed_for(&layers, krate);
        for dep in graph.deps.get(krate).into_iter().flatten() {
            if graph.workspace.contains(dep) && !allowed.contains(dep.as_str()) {
                violations.push(Violation::Forbidden {
                    from: krate.clone(),
                    to: dep.clone(),
                });
            }
        }
    }
    for &krate in UI_FREE {
        for framework in reachable(graph, krate)
            .into_iter()
            .filter(|name| is_ui_framework(name))
        {
            violations.push(Violation::UiFramework {
                krate: krate.to_owned(),
                framework,
            });
        }
    }
    violations
}

/// Every crate `krate` may depend on: the transitive closure of its row in [`LAYERS`].
fn allowed_for<'a>(layers: &BTreeMap<&'a str, &'a [&'a str]>, krate: &str) -> BTreeSet<&'a str> {
    let mut allowed = BTreeSet::new();
    let mut stack: Vec<&str> = layers.get(krate).copied().unwrap_or_default().to_vec();
    while let Some(next) = stack.pop() {
        if allowed.insert(next) {
            stack.extend(layers.get(next).copied().unwrap_or_default());
        }
    }
    allowed
}

/// Every package reachable from `krate` through non-dev dependencies.
fn reachable(graph: &Graph, krate: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![krate.to_owned()];
    while let Some(next) = stack.pop() {
        for dep in graph.deps.get(&next).into_iter().flatten() {
            if seen.insert(dep.clone()) {
                stack.push(dep.clone());
            }
        }
    }
    seen
}

fn is_ui_framework(name: &str) -> bool {
    UI_FRAMEWORKS.iter().any(|framework| {
        name == *framework
            || name
                .strip_prefix(framework)
                .is_some_and(|rest| rest.starts_with('-'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real layering, as a graph: every crate depends on exactly what LAYERS lists.
    fn clean_graph() -> Graph {
        let mut graph = Graph::default();
        for (krate, deps) in LAYERS {
            graph.workspace.insert((*krate).to_owned());
            graph.deps.insert(
                (*krate).to_owned(),
                deps.iter().map(|dep| (*dep).to_owned()).collect(),
            );
        }
        graph
    }

    fn add_dep(graph: &mut Graph, from: &str, to: &str) {
        graph
            .deps
            .entry(from.to_owned())
            .or_default()
            .insert(to.to_owned());
    }

    #[test]
    fn the_declared_layering_passes() {
        assert_eq!(check(&clean_graph()), vec![]);
    }

    #[test]
    fn a_transitively_allowed_dependency_passes() {
        let mut graph = clean_graph();
        add_dep(&mut graph, "ot-loop", "ot-domain");
        add_dep(&mut graph, "otd", "ot-api");
        assert_eq!(check(&graph), vec![]);
    }

    #[test]
    fn the_client_may_not_reach_into_the_store() {
        let mut graph = clean_graph();
        add_dep(&mut graph, "ot-client", "ot-store");
        assert_eq!(
            check(&graph),
            vec![Violation::Forbidden {
                from: "ot-client".into(),
                to: "ot-store".into()
            }]
        );
    }

    #[test]
    fn a_lower_layer_may_not_depend_upwards() {
        let mut graph = clean_graph();
        add_dep(&mut graph, "ot-domain", "ot-api");
        assert_eq!(
            check(&graph),
            vec![Violation::Forbidden {
                from: "ot-domain".into(),
                to: "ot-api".into()
            }]
        );
    }

    #[test]
    fn an_unlisted_crate_is_a_violation() {
        let mut graph = clean_graph();
        graph.workspace.insert("ot-new".into());
        assert_eq!(
            check(&graph),
            vec![Violation::Unlisted {
                krate: "ot-new".into()
            }]
        );
    }

    #[test]
    fn app_core_may_not_reach_a_ui_framework_even_transitively() {
        let mut graph = clean_graph();
        add_dep(&mut graph, "ot-client", "some-helper");
        add_dep(&mut graph, "some-helper", "dioxus-core");
        assert_eq!(
            check(&graph),
            vec![Violation::UiFramework {
                krate: "ot-app-core".into(),
                framework: "dioxus-core".into()
            }]
        );
    }

    #[test]
    fn ui_may_use_a_ui_framework() {
        let mut graph = clean_graph();
        add_dep(&mut graph, "ot-ui", "dioxus");
        assert_eq!(check(&graph), vec![]);
    }

    #[test]
    fn framework_matching_needs_a_whole_name_or_a_dash() {
        assert!(is_ui_framework("dioxus"));
        assert!(is_ui_framework("dioxus-desktop"));
        assert!(!is_ui_framework("taolib"));
        assert!(!is_ui_framework("eguide"));
    }
}
