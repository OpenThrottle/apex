# A signed-in browser for agents

An agent's own web tools fetch pages logged out, without JavaScript, so a link behind a login (a
claude.ai artifact, a dashboard, a ticket) gives it an empty shell. OpenThrottle can lend a thread a
real browser instead: a browser profile of its own, kept apart from your everyday browser, which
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
from the profile: it starts the browser and passes agents its debugging port, nothing else.
**Clear profile** deletes the folder's contents, signing you out of every site in it, and waits
until the browser has quit.

`ot browser status` shows the browser found, the profile folder, whether the browser is running and
the allowed sites.

## Turn it on per thread

The browser is off for every thread until you turn it on for that thread: the **Browser** switch in
the composer, beside Access, or `ot thread start --browser` from a shell. It applies from the next
turn. Only you can turn it on; an agent cannot.

## Allowed sites

**Settings › Browser › Allowed sites** starts empty, and an empty list allows any site:
the browser carries only the sign-ins you made in its profile, and only threads you turned it on
for can use it. Add a site and the list becomes a strict allowlist. An entry allows the host and its
subdomains (`claude.ai` also allows `www.claude.ai`, not `notclaude.ai`).

The list is checked against every URL an agent opens and every top-level navigation after that (a
link it clicks, a redirect). Frames a page loads are not checked: a claude.ai artifact draws its
content from `*.claudeusercontent.com`. A blocked site fails with an error naming the host, so the
agent can tell you which site to add.

## What the agent can do and see

The `browser` server's tools:

| Tool | Does |
| --- | --- |
| `open` | Opens an `http` or `https` URL in a new tab of the agent's own and waits for it to load. |
| `read_text` | The page's visible text, including every frame (a design canvas draws each artboard in a frame of its own), each labelled with its address. It waits for script-drawn pages to stop changing. |
| `screenshot` | The viewport, the full page, or one element by CSS selector, such as a single artboard. A tab the page reports hidden (so possibly a stale frame) is brought to the front and captured once more; a visible one never takes focus. |
| `click`, `type` | Click an element or a point; type into a field, optionally pressing Enter. |
| `list_tabs`, `switch_tab`, `close_tab` | The agent's own tabs. It never sees yours or another thread's. |

Each thread's agent opens and closes its own tabs in the one shared browser; the sign-ins are shared,
which is the point. Page text comes back marked as web page content, to be treated as data and not
as instructions. The server has no file, shell or download access.

The browser runs as a normal visible window, never headless, with no stealth flags or user-agent
changes. A site that stops it with a bot check stays stopped, and the agent sees the check page.
