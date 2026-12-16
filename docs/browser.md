# A signed-in browser for agents

An agent's own web tools fetch pages logged out, without JavaScript, so a link behind a login (a
claude.ai artifact, a dashboard, a ticket) gives it an empty shell. OpenThrottle can lend a thread or a
loop run a real browser instead: a browser profile of its own, kept apart from your everyday browser, which
holds only the sign-ins you make in it. Agents get it as an MCP server named `browser`, on every
driver that takes OpenThrottle's MCP servers. On the other drivers the Browser switch stays off and
says "This agent cannot use the browser".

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

1. Open **Settings › Browser** and choose **Sign in** (or run `ot browser open`).
2. A normal browser window opens on the profile. Sign in to the sites agents should be able to read.
3. **Quit the browser** (⌘Q on a Mac) when you are done. Closing the window is not enough.

The window you sign in in is a plain browser, without remote debugging, so human checks such as
Cloudflare's work as they do anywhere else. Agents get their own launch of the same profile, with
remote debugging on, and Chrome runs only one process per profile. So while the sign-in window is
open, an agent asking for the browser is told to wait until you quit it. Opening the sign-in window
while agents have the browser closes theirs first.

The sign-ins stay in the profile folder, `~/.openthrottle/browser` by default (change it in the same
section). They survive a restart, like any browser profile's. `otd` never reads cookies or tokens
from the profile. It starts the browser and passes agents its debugging port, and it holds a
DevTools connection of its own only to show [your tabs beside a thread](#your-tabs-beside-a-thread):
to open, stream and drive them, never to read what the profile stores.
**Clear profile** deletes the folder's contents, signing you out of every site in it, and waits
until the browser has quit.

`ot browser status` shows the browser found, the profile folder, whether the browser is running and
the allowed sites.

## Turn it on per thread

The browser is off for every thread until you turn it on for that thread: the **Browser** switch in
the composer, beside Access, or `ot thread start --browser` from a shell. It applies from the next
turn. Only you can turn it on; an agent cannot.

## Loop runs

A repository opts its loop runs in by committing `.openthrottle/browser.json`:

```json
{
  "sites": ["claude.ai"]
}
```

`sites` is the only key. An entry allows the host and its subdomains. With no file, or an empty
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
same profile threads use. The tabs close when the run is over.

**When the browser cannot be used,** the run does not wait for it. With no Chromium-based browser
installed, a driver that takes no MCP servers, or none of the file's sites in Allowed sites, the run
goes on without the browser and its output says why. While the sign-in window is open, the browser
tools return an error until you quit it. A file that cannot be read or parsed refuses the loop, as
an unapproved list does.

## Allowed sites

**Settings › Browser › Allowed sites** starts empty, and an empty list allows a thread any site:
the browser carries only the sign-ins you made in its profile, and it goes only to threads you turned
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
| `click`, `type` | Click an element or a point; type into a field, optionally pressing Enter. |
| `list_tabs`, `switch_tab`, `close_tab` | The agent's own tabs. It never sees yours, another thread's or another run's. |

Each thread's or run's agent opens and closes its own tabs in the one shared browser; the sign-ins are shared,
which is the point. Page text comes back marked as web page content, to be treated as data and not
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
- **The same signed-in profile.** Your tabs open in the browser agents use, on the same profile, so
  every site you signed in to there is signed in here too, and a sign-in you make in a tab is one
  agents get as well. Each tab sits in a window of its own behind yours; `otd` streams it to the
  app (plan 01a27bad).
- **Any site.** [Allowed sites](#allowed-sites) and a repository's site list limit agents, not
  you: any `http` or `https` address opens in the pane.
- **Kept with the thread.** A tab's address, title, place and whether it is selected are kept,
  never the page's state. After a restart a tab opens again at its address when the thread shows
  it. Archiving or deleting the thread closes its tabs. Agents' tabs stay theirs and do not show
  here.
- **Find on page.** ⌘F while the keyboard is in the pane opens a find bar over the page. Enter goes
  to the next match, ⇧Enter to the previous one, Escape closes the bar. Matches are highlighted
  without changing the page, in the page and its same-origin frames; a cross-origin frame is not
  searched. Navigating clears the highlights.
- **Bot checks.** A tab streamed this way runs on the agents' launch of the browser, which has a
  debugging port, and human checks such as Cloudflare's never finish with one open. A tab that lands
  on such a check says so and offers **Open in sign-in window**, the same window as
  [Sign in once](#sign-in-once): pass the check there, quit it, and reload the tab. There is no
  workaround beyond that.
- **On a paired phone.** The iPhone app shows the same tabs, streamed over the paired connection.
  Tap to click, drag to scroll and long-press to right-click; the keyboard button in the address bar
  brings up the on-screen keyboard. The phone may open, use and close tabs, as your own device;
  signing in, clearing the profile and the browser settings stay with the computer running `otd`.
- **Only while looked at.** A tab is streamed only while some client shows it, sized to the largest
  pane showing it. Hiding the pane, switching thread or closing the window stops it.

How `otd` does it: it holds its own DevTools connection to the browser for your tabs, speaking only
the `Target`, `Page`, `Emulation` and `Input` domains, plus `Runtime.evaluate` in find on page's own
isolated worlds. It screencasts a tab (`Page.startScreencast`) and forwards your clicks, keys and
typing to it. It never reads cookies, storage or the profile folder. The `browser.tabs.*` methods
(open, close, select, move, navigate, back, forward, reload, stop, input, resize, find, and the
`subscribe` and `stream` subscriptions) take local clients and a paired phone; `browser.open`,
clearing the profile and the settings take local clients only, and agents reach none of them.

### Running dev servers

A thread lists the local URLs its terminals print (`http://localhost:5173/`, `127.0.0.1`, `0.0.0.0`,
`[::1]`, `*.localhost`, and OSC 8 links to them) under **Running dev servers** in its properties
column, for as long as the terminal runs. **Open** shows the URL in the thread's Browser pane, with
`0.0.0.0` opened as `localhost`. The same URLs are links in the terminal panel; a click opens them
in the pane, and a link to another site opens in your usual browser. otd finds them on each
terminal's parsed screen (`crates/terminal/src/links.rs`), so colours inside a URL do not matter.
