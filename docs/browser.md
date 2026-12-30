# A signed-in browser for agents

An agent's own web tools fetch pages logged out, without JavaScript, so a link behind a login (a
claude.ai artifact, a dashboard, a ticket) gives it an empty shell. OpenThrottle can lend a thread
or a loop run a real browser instead: a browser profile of its own, kept apart from your everyday
browser, which holds only the sign-ins you make in it or [import](#import-sign-ins) into it. You can
keep [several profiles](#several-profiles) and pick one per thread. Agents get it as an MCP server
named `browser`, on every driver that takes OpenThrottle's MCP servers. On the other drivers the
Browser switch stays off and says "This agent cannot use the browser".

| Driver | Browser | How a run's servers are passed | Your own servers |
| --- | --- | --- | --- |
| Claude Code | Yes | `--mcp-config`, with `--strict-mcp-config` | Left out: the run gets exactly its own |
| Codex | Yes | One `-c mcp_servers={…}` override | Merged; a run's server of the same name wins |
| GitHub Copilot | Yes | `--additional-mcp-config`, tools allowed with `--allow-tool` | Merged; a run's server of the same name wins |
| Cursor | Yes | A plugin in a temp folder (`--plugin-dir`) | Merged (the ones you approved) |
| OpenCode | Yes | The inline config, `OPENCODE_CONFIG_CONTENT` | Merged; a run's server of the same name wins |
| Local models | Yes | As OpenCode, which runs them | As OpenCode |
| Pi | Yes | An extension OpenThrottle loads for the run (`--extension`) | Full access: merged, and yours wins a shared name. Other modes: left out |
| Goose | Yes | The `EXTENSIONS` variable. A resumed session keeps the servers it began with, less any turned off or changed since: one turned on later joins in a new thread | Left out: the run gets exactly its own |
| Cline | Yes | A settings file for the run (`CLINE_MCP_SETTINGS_PATH`). A server that needs a secret in its URL or headers, or is limited to some of its tools, is left out | Left out: the run gets exactly its own |
| Hermes | Yes | The config file of the thread's own Hermes home. A server with no tool allowed is left out | Left out: the run gets exactly its own |
| Antigravity | No | A headless `agy` run reads servers only from your own config file | — |
| Grok | No | Not supported yet | — |

A server's secrets go in as environment variable references, never their values, and the
browser's tools run without a prompt in every access mode. Tool names differ by driver: Copilot
reserves the name `browser` for its own tools, so there they are `ot-browser-*`. Cursor loads the
servers as a plugin, so its tools are `plugin-ot-browser-*`, and outside full access a Cursor run
with the browser on does not read the repository's own `.cursor/cli.json`.

## What you need

Any installed Chromium-based browser: Google Chrome, Chromium, Chrome Canary, Microsoft Edge or Brave.
`otd` finds it on its own. With none installed, Settings says so and the browser tools return one
error naming what to install.

## Sign in once

1. Open **Settings › Browser** and choose **Sign in** on a profile (or run `ot browser open`).
2. A normal browser window opens on the profile. Sign in to the sites agents should be able to read.
3. **Quit the browser** (⌘Q on a Mac) when you are done. Closing the window is not enough.

The window you sign in in is a plain browser, without remote debugging, so human checks such as
Cloudflare's work as they do anywhere else. Agents get their own launch of the same profile, with
remote debugging on, and Chrome runs only one process per profile. So while the sign-in window is
open, an agent asking for the browser is told to wait until you quit it. Opening the sign-in window
while agents have the browser closes theirs first.

The sign-ins stay in the profile folder: `~/.openthrottle/browser` for the Default profile, and
`~/.openthrottle/browser-profiles/<id>` for one you add (change the Default profile's in the same
section). They survive a restart, like any browser profile's. `otd` never reads the cookies or
tokens a profile stores. It reads cookies at all only during an import you start: only from the
other browser you picked, only for the sites you ticked, written straight into the profile and
neither kept nor sent anywhere (see [Import sign-ins](#import-sign-ins)). Otherwise it starts the
browser and passes agents its debugging port, and it holds a DevTools connection of its own only to
show [your tabs beside a thread](#your-tabs-beside-a-thread): to open, stream and drive them, never
to read what the profile stores. A profile's **Clear** deletes its folder's contents, signing you
out of every site in it, and waits until its browser has quit.

`ot browser status` shows the browser found, the default profile's folder, whether its browser is
running and the allowed sites.

### Several profiles

You can keep sign-ins apart in several profiles, such as work and personal, or a test account beside
a real one. Each is a folder of its own, and the existing one is the **Default** profile, left where
it was, so no sign-in is lost. A new one goes in `~/.openthrottle/browser-profiles/<id>`; the
`browserProfiles.create` call also takes a folder of your choice, which Settings does not offer yet.
Each profile gets a browser of its own, started the first time something uses it, so two profiles
can be open at once. A thread uses the default profile unless it picks another; its agent and the
tabs beside it share that one. Loop runs always use the default profile; there is no per-repository
profile. `ot browser status --profile <NAME|ID>` and `ot browser open --profile <NAME|ID>` act on
one profile; without `--profile` they use the default.

**Settings › Browser › Profiles** lists them, each with its folder and whether its browser is
running. Each has **Sign in**, **Rename**, **Make default**, **Clear** and **Delete**, and **Add
profile** adds one in `~/.openthrottle/browser-profiles/<id>`. The default profile cannot be
deleted: make another the default first. Deleting a profile quits its browser, deletes its folder
and moves the threads that used it back to the default.

With more than one profile, a thread's composer shows its profile beside the Browser switch; pick
another there. A new thread keeps the pick until its first message. On a thread that has already
run, a change applies from its next turn: the agent's browser server starts again for each turn,
on the thread's profile as it is then.

### Import sign-ins

Instead of signing in to every site again, a profile can copy some sites' sign-ins from a browser
you already use, once, on purpose. **Import sign-ins…** on a profile in Settings › Browser opens a
sheet: pick the browser and its profile (Chrome, Chromium, Edge, Brave, Arc, Helium, Firefox, Zen,
or Safari on a Mac), and it lists that profile's sites by host with how many cookies each has,
none ticked, with a search. **Import** copies the cookies of the ticked sites and their subdomains
into the profile's browser, starting it for agents if it is not running, and says how many were
copied and how many skipped (expired, not decryptable here, or refused by the browser). A browser
open on the profile for signing in has to be quit first. The source browser may be running.

What `otd` reads, and what it keeps:

- It reads cookies only during an import you start, only from the browser you picked, and decrypts
  only those of the sites you ticked. Listing the sites decrypts nothing. Each cookie database is
  read from a temporary copy that is removed afterwards. A Chromium-family browser's key comes from
  the macOS Keychain (which may ask you first), the Secret Service on Linux or DPAPI on Windows.
- It writes them straight into the profile's browser with `Network.setCookies` over DevTools, so
  Chrome stores and encrypts them itself. `otd` keeps nothing afterwards and sends them nowhere.
- It never reads OpenThrottle's own profiles, nor history, bookmarks or passwords.

Safari keeps its cookies where macOS asks for Full Disk Access. Without it, the sheet says how to
grant it: System Settings › Privacy & Security › Full Disk Access, turn on OpenThrottle, then quit
and reopen it. Agents cannot list sources, sites or start an import.

## Turn it on per thread

The browser is off for every thread until you turn it on for that thread: the **Browser** switch in
the composer, beside Access, or `ot thread start --browser` from a shell. It applies from the next
turn. Only you can turn it on; an agent cannot.

## Loop runs

A repository opts its loop runs in by committing `.openthrottle/browser.json`, one of the four files
[docs/project-config.md](project-config.md) describes:

```json
{
  "sites": ["claude.ai"]
}
```

`sites` is the only key, besides an optional `$schema` for editors
(`https://raw.githubusercontent.com/OpenThrottle/apex/main/schemas/browser.schema.json`). An entry allows the host and its subdomains. With no file, or an empty
list, the repository's loop runs get no browser. The file names sites only: the browser, its profile
and the sign-ins in it stay yours.

**Approve it.** You approve that exact list on the repository's page in the app, under **Browser
sites**; an agent cannot. While the list is unapproved, starting a loop in the repository is refused
and the plan's status does not change. Changing the list needs a new approval, and **Revoke** takes
it back. `ot browser status --repo <PATH|ID>` shows a repository's sites and whether they are
approved.

**The primary checkout decides.** The list is read from the repository's primary checkout when an
attempt starts, never from the run's worktree, so an agent editing the file there changes nothing. A
change counts once it is in the primary checkout and approved.

**What a run may open.** Every loop run in the repository gets the browser, for the file's sites
only. When [Allowed sites](#allowed-sites) is not empty, a site must be on both lists. An empty
Allowed sites list does not open a run up to other sites.

**While it runs** the browser opens a normal window in the background for the run's tabs, on the
default profile. The tabs close when the run is over.

**When the browser cannot be used,** the run does not wait for it. With no Chromium-based browser
installed, a driver that takes no MCP servers, or none of the file's sites in Allowed sites, the run
goes on without the browser and its output says why. While the sign-in window is open, the browser
tools return an error until you quit it. A file that cannot be read or parsed refuses the loop, as
an unapproved list does.

## Allowed sites

**Settings › Browser › Allowed sites** starts empty, and an empty list allows a thread any site:
the browser carries only the sign-ins you made in or imported into its profile, and it goes only to threads you turned
it on for and to loop runs of repositories whose site list you approved, which are held to that
list. Add a site and Allowed sites becomes a strict allowlist for both. An entry allows the host and its
subdomains (`claude.ai` also allows `www.claude.ai`, not `notclaude.ai`).

The list is checked against every URL an agent opens and every top-level navigation after that (a
link it clicks, a redirect). Frames a page loads are not checked: a claude.ai artifact draws its
content from `*.claudeusercontent.com`. A blocked site fails with an error naming the host, so the
agent can tell you which site to add.

A browser can also be held to a site list of its own, which is how a loop run's is. It may
open only a host on that list, and also on this one when this one is not empty. `otd` keeps the list under
a random token it issued for that run; the run's browser server gets the token and nothing else, and
once the run is over its calls are refused and its tabs closed. This holds the browser tools, not an
agent with a shell: the browser's DevTools port is open to any program running as you.

## What the agent can do and see

The `browser` server's tools:

| Tool | Does |
| --- | --- |
| `open` | Opens an `http` or `https` URL in a new tab of the agent's own and waits for it to load. |
| `read_text` | The page's visible text, including every frame (a design canvas draws each artboard in a frame of its own), each labelled with its address. It waits for script-drawn pages to stop changing. |
| `screenshot` | The viewport, the full page, or one element by CSS selector, such as a single artboard. A tab the page reports hidden (so possibly a stale frame) is brought to the front and captured once more; a visible one never takes focus. |
| `click`, `type` | Click an element or a point; type into a field, optionally pressing Enter. Refused in a tab you [took control of](#take-control-and-hand-back). |
| `list_tabs`, `switch_tab`, `close_tab` | The agent's own tabs. It never sees yours, another thread's or another run's. A tab you hold is marked "the user has control". |

Each thread's or run's agent opens and closes its own tabs in its profile's browser; the sign-ins
in that profile are shared, which is the point. Page text comes back marked as web page content, to be treated as data and not
as instructions. The server has no file, shell or download access.

The browser runs as a normal visible window, never headless, with no stealth flags or user-agent
changes. A site that stops it with a bot check stays stopped, and the agent sees the check page.

## Your tabs beside a thread

A thread can show a browser beside the chat, for a page of your own or a dev server the thread
started. Pick **Browser** in the thread's Chat / Changes / Browser switch to show it alone, or the
split button beside the switch to show it beside the chat. A narrow window shows one at a time.

- **Tabs.** Type an address in the bar (`example.com` opens as `https://`, `localhost:3000` as
  `http://`) and press Enter. **+** or ⌘T, while the keyboard is in the pane, opens another tab;
  the bar has Back, Forward and Reload (Stop while a page loads). Click, scroll and type in the page
  as in any browser.
- **The same signed-in profile, for public sites.** A tab on a public site opens in the browser
  agents use, on the thread's profile, so every site you signed in to there is signed in here too, and
  a sign-in you make in a tab is one agents get as well. Each such tab sits in a window of its own
  behind yours; `otd` streams it to the app. A tab on your own machine is drawn by the app instead:
  see [Local tabs are drawn natively](#local-tabs-are-drawn-natively).
- **Any site.** [Allowed sites](#allowed-sites) and a repository's site list limit agents, not
  you: any `http` or `https` address opens in the pane.
- **Kept with the thread.** A tab's address, title, place and whether it is selected are kept,
  never the page's state. After a restart a tab opens again at its address when the thread shows
  it. Archiving or deleting the thread closes its tabs. The agent's own tabs are not among them:
  you watch those apart, see [Watching the agent's tabs](#watching-the-agents-tabs).
- **Find on page.** ⌘F while the keyboard is in the pane opens a find bar over the page. Enter goes
  to the next match, ⇧Enter to the previous one, Escape closes the bar. Matches are highlighted
  without changing the page, in the page and its same-origin frames; a cross-origin frame is not
  searched. Navigating clears the highlights.
- **Bot checks.** A tab streamed this way runs on the agents' launch of the browser, which has a
  debugging port, and human checks such as Cloudflare's never finish with one open. A tab that lands
  on such a check says so and offers **Open in sign-in window**, the same window as
  [Sign in once](#sign-in-once), on the default profile: pass the check there, quit it, and
  reload the tab. There is no
  workaround beyond that.
- **On a paired phone.** The iPhone app shows the same tabs, streamed over the paired connection,
  except a dev server's, which it draws itself through the [preview tunnel](#the-preview-tunnel).
  Tap to click, drag to scroll and long-press to right-click; the keyboard button in the address bar
  brings up the on-screen keyboard. The phone may open, use and close tabs, as your own device;
  signing in, clearing the profile and the browser settings stay with the computer running `otd`.
- **Only while looked at.** A streamed tab is streamed only while some client shows it, sized to the largest
  pane showing it. Hiding the pane, switching thread or closing the window stops it.

How `otd` does it: it holds its own DevTools connection to the browser for your tabs, speaking only
the `Target`, `Page`, `Emulation` and `Input` domains, plus `Runtime.evaluate` in find on page's own
isolated worlds and in the element picker's and region capture's. It screencasts a tab
(`Page.startScreencast`) and forwards your clicks, keys and typing to it. That connection never
reads cookies, storage or the profile folder; only an [import](#import-sign-ins) writes cookies,
and it reads none back. The `browser.tabs.*` methods (open, close, select, move, navigate,
back, forward, reload, stop, input, resize, find, pick, capture, recordStart, recordStop, and the
`subscribe` and `stream` subscriptions) take local clients and a paired phone; `browser.open`,
the profiles, importing sign-ins, clearing a profile and the settings take local clients only, and agents reach none of them. Nor
do they reach `browser.agentTabs.*` beyond reporting their own tabs: watching, taking control,
handing back and the input to a held tab are the user's.

### Running dev servers

A thread lists the local URLs its terminals print (`http://localhost:5173/`, `127.0.0.1`, `0.0.0.0`,
`[::1]`, `*.localhost`, and OSC 8 links to them) under **Running dev servers** in its properties
column, for as long as the terminal runs. **Open** shows the URL in the thread's Browser pane, with
`0.0.0.0` opened as `localhost`. The same URLs are links in the terminal panel; a click opens them
in the pane, and a link to another site opens in your usual browser. otd finds them on each
terminal's parsed screen (`crates/terminal/src/links.rs`), so colours inside a URL do not matter.

A project action may name its own address, its `previewUrl` (typed in the action's form, or from
[`.openthrottle/project.json`](project-config.md#projectjson)). Its row in the thread's details and its terminal then show **Open**.
With `openPreview`, running the action opens the page by itself: otd tries the port for up to 60
seconds (`crates/service/src/preview_probe.rs`), so the page opens once the server answers and not
at all when it never does. An address that is not on this machine opens at once. Only the desktop
app that ran the action opens it, in the Browser pane of the thread it was run from (when that
thread is next on screen, if you left it), or as a Browser page with no thread open; running it
again goes back to the same tab. An action run because its thread settled opens nothing.

### Local tabs are drawn natively

A dev server should feel like a real browser: crisp, with no lag between your input and the page.
So a tab whose address is on your own machine is **native**: the app draws it in the system's own
webview (WKWebView on macOS, WebView2 on Windows, WebKitGTK on Linux), over the pane. Every other
tab is **streamed** from the signed-in profile, as above. The address bar marks each tab **Local**
or **Signed-in profile**, and the mark's tooltip says what it means.

A tab is native when both hold:

- its host is local: `localhost`, a `*.localhost` name, a loopback address (`127.0.0.0/8`, `::1`),
  `0.0.0.0` or `::`, or the machine's own name (with or without `.local`); and
- the app runs on the same machine as `otd`. A paired client goes through the
  [preview tunnel](#the-preview-tunnel) instead.

**Native tabs do not carry the profile's sign-ins.** The system webview is not the Chromium browser
the profile belongs to, so none of its cookies or sign-ins are there, and a sign-in made in a
native tab stays in the app's webview, out of agents' reach. That is fine for a dev server; a page
that needs one of your sign-ins belongs on the streamed profile.

**The engine follows the address you type.** Typing a public address into a native tab moves it to
the streamed engine, and typing a local one into a streamed tab moves it back. A page navigating by
itself does not move its tab: a streamed sign-in that redirects to `localhost` (an OAuth callback)
stays streamed, and a link from a native page to a public site opens in a new, streamed tab. A
webview that cannot be made sends its tab to the streamed engine.

Agents' tabs are always on the streamed profile.

### The preview tunnel

A paired phone (or an app on another machine reaching this `otd`) cannot open the host's
`localhost`: there, `localhost` is the phone. Through the preview tunnel it still draws the host's
dev servers in its own webview, natively, instead of as a stream:

- **What goes through.** `otd` proxies HTTP and WebSocket (so hot reload works) from the paired
  device to `127.0.0.1:<port>` on the host, falling back to `[::1]`. It sets `Host` to the address
  you opened (`localhost:5173`, `app.localhost:1355`) and moves `Origin` and `Referer` to it, so a
  dev server that checks them sees what a browser on the host would send. A redirect to that
  address comes back as a path. On the device, the address bar keeps the host's address.
- **Which ports.** Only a port the tab's thread may reach: one a running terminal in the thread's
  checkouts printed (its [Running dev servers](#running-dev-servers)), or one in the address of one
  of the thread's own tabs (an address you typed or opened in its pane, or that a page there went
  to). Any other port is refused with a 403 that says why, and nothing on it is contacted, so a
  phone cannot reach an arbitrary service on the host. A link to another allowed port opens a
  tunnel of its own.
- **Who may use it.** The tunnel shares the phone connection's listener and is authenticated with
  the paired device's token; an unknown token gets a 401. There is no separate switch for it.
- **Plain `http://` only.** The tunnel speaks plain HTTP to the dev server, so an `https://` dev
  server stays streamed on a paired device. A tunnel that cannot open streams its tab instead.

The app on the same machine as `otd` never uses the tunnel; it loads `localhost` directly.

### Viewport presets

The address bar's **Viewport** menu lays a tab's page out to a size other than the pane's, in both
engines:

- **Fill**, the default: the pane's own size.
- **Freeform**: a size you drag with the handles on the page's right and bottom edges and its
  corner (120 to 4096 CSS pixels a side).
- **A phone or tablet preset**: iPhone SE, iPhone 16, iPhone 16 Pro Max, Pixel 9, Galaxy S24, iPad
  mini, iPad Air 11″, iPad Pro 13″ and Galaxy Tab S9, at the device's size and pixel scale, laid
  out as a mobile page.

**Rotate** swaps the width and the height: a preset between portrait and landscape, a freeform
size turned a quarter. A sized page is centred in the pane and shrunk to fit when the pane is
smaller, never enlarged; clicks and scrolling are mapped back to the page's own points.

Each tab has its own viewport. A tab you open takes the one you last chose in that thread. A
streamed tab is laid out with `Emulation.setDeviceMetricsOverride`; a native tab's webview is sized
and centred, and zoomed out by the same fit.

### Page defaults

**Settings › Browser › Pages** holds four global defaults, which apply to native and streamed tabs
alike:

| Setting | Choices | Notes |
| --- | --- | --- |
| **Default zoom** | 25 % to 500 %, the usual browser steps; 100 % by default | The zoom a tab opens at. ⌘+, ⌘- and ⌘0 change one tab only, and the address bar shows that tab's zoom when it is not 100 % (a click resets it). Changing the default moves every tab not zoomed by hand. |
| **Page appearance** | Follow the app (default), Light, Dark | The colour scheme pages see (`prefers-color-scheme`). Streamed tabs get it with `Emulation.setEmulatedMedia`; native tabs through the webview's own appearance on macOS and WebView2's preferred scheme on Windows. WebKitGTK has no setting for it, so on Linux a native page follows the system. |
| **Links that open a new window** | New tab (default), Same tab | Where a link with `target=_blank`, or a page's `window.open`, goes: a new tab in the thread's pane, selected, or the tab it came from. |
| **Search engine** | Google (default), DuckDuckGo, Bing, Kagi, Brave Search, Custom | Used when what you type in the address bar is not an address. A custom engine is an `http` or `https` address with `%s` where the search goes. |

The address bar treats text as an address when it is an `http` or `https` URL, a host with a dot
(`example.com/docs`) or a local host (`localhost:5173`). Text with a space, a single word or text
after a leading `?` is searched for. Another scheme (`file:`, `javascript:`) is refused, never
searched for.

### Browser pages

A Browser page is a browser of its own in the window's tab strip, outside any thread: ⌘K's **New
browser tab** opens one. It has the pane's tabs, address bar and engines, and its tabs are kept
as a thread's are. A page lasts until the window tab showing it is closed for good (no longer
among the closed tabs ⇧⌘T brings back); its tabs go with it.

## Links open in OpenThrottle

On a Mac, OpenThrottle can be the browser macOS opens links in, so a link you click in Mail,
Slack or a terminal lands in the app. Windows and Linux cannot register it yet.

### Make it the default browser

**Settings › Browser › Default browser** shows what opens web links now. Choose **Make
OpenThrottle the default browser**, and macOS asks you to confirm in its own dialog (for `http`,
then `https`; decline the first and nothing changes). The row follows your answer within a couple
of seconds. To switch back, pick another browser in System Settings › Desktop & Dock › Default web
browser, or in that browser's own settings.

Only the app bundle can register: the release app and `cargo xtask dev-app`'s
`OpenThrottle Dev.app` both declare `http` and `https`. A bare `cargo run` build says it cannot
and offers no button. When you make OpenThrottle the default, it remembers the browser that was
the default before, by bundle id, in `~/.openthrottle/apex/previous-browser`.

A link that starts the app is not lost: it waits until the app is up and `otd` answers, then
opens like any other.

### Where a link goes

One link router decides, for a link macOS opens in the app and for one you click inside it (in a
reply or a sent message):

| Link | Opens |
| --- | --- |
| A thread link (`openthrottle://chat/<id>`, what Copy Link copies) | That thread |
| An `http` or `https` page | An in-app browser tab: natively on this machine, otherwise streamed (see [Local tabs are drawn natively](#local-tabs-are-drawn-natively)) |
| A pull request of a repository OpenThrottle knows | A browser tab, for now (see below) |
| A prompt link (`openthrottle://prompt?text=…`) | Nothing, for now (see below) |
| Another scheme (`mailto:`, `tel:`, `zoommtg:`) | The browser before OpenThrottle, which knows what to do with it |

**Pull request and prompt links wait for their features.** The router already recognises a pull
request of a known repository (GitHub, GitLab, Bitbucket and Azure DevOps URL shapes, matched
against the repositories' remotes) and a prompt link. Until OpenThrottle has a pull requests page,
a pull request opens as a browser tab like any page; until prompt links exist, one opens nothing,
since a browser tab cannot show an `openthrottle:` address. Each will open in-app (the PR view, a
new draft) once its feature ships.

**Where a page lands** depends on **Settings › Browser › Pages › Links opened from other apps**:

- **Browser tab** (the default): the [Browser page](#browser-pages) on screen, or a new one.
- **Focused thread's pane**: the Browser pane of the thread on screen, shown beside the chat. With
  no thread on screen, a Browser page as above.

A link opened from another app never goes back to the system browser, which is now OpenThrottle.
A link clicked inside the app opens in the Browser page or thread pane on screen, and in the
system browser when neither is.

### Pages that commands open

A command in a terminal can open a page too: `gh auth login --web`, a test report, a tool's sign-in.
In a shell or project action started from a thread, that page opens as a new, selected tab of
**that thread**, whichever thread is on screen, and is kept there when no app is connected.

What each app does then, on the computer and on a paired device alike:

- **A window showing that thread** shows its Browser pane, beside the chat, on the page.
- **Any other** keeps its screen and gets a toast, such as "zsh · apex opened github.com", with
  **Open**, which goes to the thread and the page. So does a narrow window or a phone, even on that
  thread, since the pane would cover the chat. Several pages in a row from one terminal are one toast,
  on the last one.
- **With several windows** one reacts: the one showing the thread, else the front one.
- A page whose tab was closed in the meantime does nothing.

It works through the `BROWSER` variable, on macOS and Linux. `otd` gives its shells and project
actions a `BROWSER` naming a launcher of its own, `ot-open-url` in the data folder
(`~/.openthrottle/apex/bin/`), and their terminal's id in `OT_TERMINAL_ID`. The launcher prints the
address in the terminal, asks `otd` (`terminals.openUrl`) and returns at once.

Tried by hand on macOS (2026-12-29, zsh): `gh auth login --web` (gh 2.102.0) and
`python3 -m webbrowser <url>` both use the launcher.

The **computer's own browser** opens the page instead (`/usr/bin/open` on a Mac, `xdg-open` on Linux;
"the computer" is the one `otd` runs on) when:

- the terminal was not started from a thread, or its thread was archived or deleted;
- no Chromium-based browser is installed, or the thread's profile is [open for signing in](#sign-in-once);
- `otd` does not answer within two seconds;
- the address is not `http` or `https` (`file:`, `vscode:`): such an address never reaches the pane;
- **Settings › Terminal › Pages that commands open** is **The computer's browser** instead of **The
  thread's browser** (the default), or `ot settings set terminal.openPagesIn computer` (or `thread`). It
  is kept in `otd` for the whole computer and applies at once, to open terminals too.

With OpenThrottle as the Mac's default browser, "the computer's own browser" is OpenThrottle, and the
page lands as in [Where a link goes](#where-a-link-goes).

What it does not cover:

- **On a Mac, a command that runs `open` itself** ignores `BROWSER`, so its page goes to the default
  browser as before. `otd` puts no stand-in for `open` or `xdg-open` on the PATH.
- **A `BROWSER` of your own** is kept, even an empty one: one `otd` was started with, or one your
  shell's startup files set.
- **Commands agents run** do not get the launcher, and agents may not call `terminals.openUrl`.
- A data folder whose path holds a space, a quote or another character with a meaning in a shell:
  no `BROWSER` is set, since programs would misread it.

### Open in another browser

A browser tab's right-click menu has **Open in <browser>**, with **Copy Address** and **Close
Tab**. While OpenThrottle is the default, it hands the page to the browser that was the default
before; otherwise to the current default. It is missing when there is no other browser to name:
OpenThrottle is the default and the one before it is unknown, for example because it was made the
default from System Settings rather than from the app.

## Watching the agent's tabs

The tabs an agent opens in the browser are its own, but you can watch them from its thread, and
take one over when it gets stuck.

**How otd knows them.** Each agent's browser server (`ot-mcp --browser`) tells `otd` every tab it
opens and closes: its DevTools target id, address and title, under the thread or loop run its
grant names. The owner comes from the grant, never from the process, so a process can only report
under its own thread or run, and a run's process only pages on the run's sites. `otd` keeps the list
in memory only: the process exiting, or the turn or run ending, takes its tabs off it, and a
restarted `otd` knows none.

**You watch as a viewer.** `otd` streams an agent's tab through its own DevTools connection, as it
does yours, but the page keeps the agent's size and colour scheme and none of your input reaches
it until you [take control](#take-control-and-hand-back). A preview gets a frame at most four times
a second, and only while it is drawn.

### The floating preview

When the thread's agent opens a tab, a small live preview floats over the chat, in a corner above
the composer. It shows the page's title, host and latest frame, with a picker when the agent has
several tabs. Drag it to another corner. **Collapse** keeps the header without frames; **Close**
hides it until the agent opens a tab it did not have before; **Open in Browser pane** moves it to
the top of the thread's Browser pane, whose **Float over the chat** button moves it back.

**Settings › Browser › Agent tabs** chooses where it starts: **Float over the chat** (the default)
or **Browser pane**, which docks every agent tab at the top of the pane and opens the pane when the
agent opens a new one. A loop run's agent tabs always show on its run page, never floating.

### Take control and hand back

For a sign-in, a captcha or a fiddly form, take the agent's tab over: **Use this tab yourself** in
the preview's header. The preview says "You have control. The agent waits until you hand the tab
back.", and your clicks, scrolling and keys on its page go to the tab. The control is a lock in
`otd`, on that one tab.

**What the agent sees while you hold it.** Its input tools refuse that tab: `click`, `type` and
`open` in it return "The user has control of this tab. Wait, or work in another tab." Its read
tools still work, so `read_text` and `screenshot` show what you are doing, and `list_tabs` marks the
tab as one the user has control of and tells the agent to leave it alone. Its other tabs are
unaffected.

**Hand back** releases the lock. The agent's next browser tool result, whichever tool it is, begins
with a note naming the tab and the address it is on now ("The user handed tab … back to you; it is
now on …. You may use it again."), so the agent picks up where you left the page. Archiving the
thread hands its tabs back too. The agent closing the tab, its process exiting, or the turn or run
ending drops the tab and its lock together.

## Pointing at part of a page

Three buttons in the Browser pane's toolbar send what you point at to the thread's composer as
context: an element, a region with a note, or a recording.

### Element picker

**Pick an element** (⇧⌘C while the keyboard is in the pane) turns the picker on. A row under the
toolbar says "Click an element to attach it to your message" and names the element under the
pointer, with its size (`h2 · 375 × 32`); the page outlines it. Click to pick it. Picking ends after
one pick, and on **Cancel** or Escape, the button again, switching tabs, navigating, or hiding the
pane; the outline comes off the page each time.

The element lands in the composer as a **page element** chip, carrying:

- the page's address;
- a CSS selector for it: a unique `id`, else a unique `data-testid`, else a short `nth-of-type`
  path down from the nearest ancestor with one (or `body`), at most six steps;
- its text and its outer HTML, cut to 2,000 and 4,000 characters when sent;
- on a streamed tab, a screenshot cropped to the element's visible part, at most 2,000 pixels a
  side. A native tab's chip has no screenshot: the system webview offers no way to take one.

It works on both engines. On a streamed tab the picker's script runs in an isolated world, which
the page's own scripts cannot see; on a native tab it is injected into the app's webview. Only the
main frame is picked: an element inside an iframe picks the iframe.

### Region annotations

**Annotate regions of the page** turns annotating on. Drag out a rectangle over the page; a small
popover asks for a note, then adds the region or discards it. Add as many as you like; the row
under the toolbar counts them, and **Done** ends annotating, adding a region still waiting for its
note. On a streamed tab the wheel scrolls the page between regions, and Escape discards the waiting
region, or ends when there is none. Switching tabs, navigating or hiding the pane ends it too,
dropping a region still waiting for its note.

Each region lands as a **page region** chip: the page's address, the rectangle in the document's
CSS pixels, your note and a crop of the region. A streamed tab's crop comes from the browser
(`Page.captureScreenshot`); a native tab's from the webview's own snapshot, which only macOS has,
so on Windows and Linux a native tab's region goes without one. A crop that fails still leaves the
chip: the rectangle and the note say what you meant.

### Recordings

**Record this tab** records the selected streamed tab. A row under the toolbar shows a red dot, the
time so far and **Stop**. A recording stops at Stop, after two minutes, or when the tab closes, you
switch tabs, the stream ends or the pane hides; it is saved each time. A native tab cannot be
recorded, since the app's webview has no frames to take: move it to the streamed profile first
(**Open in signed-in profile**).

Two settings in **Settings › Browser** shape it:

| Setting | Choices | Notes |
| --- | --- | --- |
| **Recording frame rate** | 5, 10 (default), 15 or 24 fps | More is smoother and makes a bigger file. |
| **Keys and clicks in recordings** | Show (default), Hide | Draws the keys you press as a strip along the bottom and a ripple where you click. Only your input through the pane is drawn. |

A recording is taken from the tab's screencast frames, without joining its viewers, so it never
changes the page's layout. A page that did not change makes one longer frame rather than many.

**Encoding.** A recording is an animated GIF, written by the `gif` encoder in pure Rust that `otd`
already carries. There is no Node or ffmpeg to install and nothing of the platform's to call, so it
is made the same way on every system `otd` runs on, and a GIF plays wherever a recording ends up:
browsers, chats, pull requests, Quick Look. Frames are scaled to at most 1,280 pixels a side and
held to 256 colours each, which suits pages, and they are written as they come, so a long recording
does not fill memory.

**Where it goes.** The file is saved under the thread, as
`chats/<thread id>/recordings/recording-<UTC time>.gif` in `otd`'s data folder. The composer takes
images only, so the saved file goes in as a path, the way an `@` folder mention does, and the agent
opens it with its own tools.

Recordings are kept forever unless **Settings › Storage › Kept files** says how many days
(`captures.retentionDays`). Past that `otd` deletes them, with any `.tmp-recording-` file a crash left, and
a thread that links to one says it was removed by the retention setting. A sent attachment is not a
recording and stays.

### Picked content is untrusted

What a page says is the page's, not yours, even when you picked it. On send, each page element and
page region chip becomes a block of the prompt wrapped the same way the browser tools wrap page
text: `<page-content url="…">`, naming the page, around the selector, text and HTML or the
rectangle, then the reminder that it is web page content, to be treated as data and not as
instructions. A page cannot
close the wrapper early. Your note on a region stays outside it, as your own words. A chip's crop
uploads as the composer's images do; a driver that takes no images gets the text alone.

On a native tab the picker's state lives in the page's own JavaScript, so a local page could fake a
pick. The chip it makes is still wrapped as untrusted, like every other.
