# Themes

A theme is one JSON file: a name, light colours, dark colours or both, and optionally `css` and an image beside it
([schemas/theme.schema.json](../schemas/theme.schema.json)). Settings › Appearance makes, edits,
imports and exports them. A machine's `otd` can also offer themes to its apps, from a folder, with `ot theme`,
or through an agent's MCP tools.

## Choosing one

Settings › Appearance has a card for each theme: the card sets light and dark, one of its previews that side alone. ⌥⌘A
(Ctrl+Alt+A on Windows and Linux) opens a picker that shows each theme on the whole app before you keep one, and ⌥⇧⌘A
goes through System, Light and Dark. In a narrow window and on a touch screen, **Change theme** above the cards opens
the picker.

## On an iPhone or iPad

- Your themes are this device's own, in the app's sandbox (`Library/Application Support/app-themes/`). They survive an
  update of the app and go when it is deleted.
- **Import theme** and **Choose image** open the system's picker; JSON can be pasted too. **Export** opens the share sheet.
- The themes of the paired computer are listed. The device never switches to its default by itself.
- The status bar's text is light or dark by the background of the theme on screen.
- There is no Material You: it is Android's, and there is no Android app.

## The format

Colours are `#RRGGBB`. The **short form** is for one side, light or dark:

```json
{
  "name": "Dusk",
  "appearance": "dark",
  "canvas": "#101820",
  "accent": "#FFAA00",
  "colors": { "tone-success": "#7FD1AE" },
  "syntax": { "keyword": "#FFAA00" }
}
```

`canvas` is the page's background and `accent` the colour of links, selected controls and running work. `colors` and
`syntax` are optional. The **full form** has `light`, `dark` or both, each with `colors` (at least `surface` and
`tone-active`) and optionally `syntax`:

```json
{
  "name": "Dusk",
  "light": { "colors": { "surface": "#FFFFFF", "tone-active": "#9A5B00" } },
  "dark": { "colors": { "surface": "#101820", "tone-active": "#FFAA00" } }
}
```

In both, a colour left out is derived from the background and the accent, and derived text reads at 4.5:1 or
more. A colour that is given is used as it is. A file cannot mix the two forms, is at most 256 KiB, and may have other keys,
which are ignored. A theme with one side can be chosen for that side only.

The names in `colors`:

| Colours | Names |
| --- | --- |
| Backgrounds: the page; cards, menus and bars; logs and command output; code | `surface`, `surface-raised`, `log-background`, `code-background` |
| Text, and secondary text | `text`, `text-muted` |
| Lines between and around things, and the line beside a quote | `border`, `quote-rule` |
| Text fields: background, border, border while typing | `input-background`, `input-border`, `input-border-focus` |
| The accent, and what is on it | `tone-active`, `on-accent` |
| Status. Success is also added lines, danger removed ones | `tone-success`, `tone-warning`, `tone-danger`, `tone-neutral` |
| Added and removed lines in the colourblind palette | `diff-added-alt`, `diff-removed-alt` |
| Agents in the usage charts | `chart-claude`, `chart-codex`, `chart-other` |

`syntax` has `comment`, `text` (strings), `number` and `keyword`. `css` and `imageOverlay` go beside `name` and are
described below.

## Themes a machine publishes

`otd` offers the themes in `<data dir>/themes/` (`~/.openthrottle/apex/themes/`) to the apps connected to it: one JSON
file each, with its image beside it. It watches the folder, so saving a file changes every app that is in that
theme. A file that is half written or broken keeps the theme as it last read, until `otd` restarts, and Settings ›
Appearance names it with its error. Duplicate makes a copy that is this device's own.

A machine can have a **default theme**. Each desktop app switches to it once, or on its next connection when it was
away; a theme chosen afterwards stays until another default is set. An iPhone or iPad lists the published
themes and does not switch by itself.

A published theme's `css` is **not applied until you allow that exact text on that device**, with View CSS and
Allow on its card, and changed CSS asks again. Its colours and image apply at once.

### From a shell

```bash
ot theme list                                  # published and built-in ids, the default, and broken files
ot theme show [<id>]                           # a theme's JSON; the default theme's with no id
ot theme publish dusk.json [--image dusk.jpg]  # offer it, or replace the published one of that name
ot theme set dusk                              # make it the default: the desktop apps switch to it
ot theme clear                                 # no default; the apps keep the theme they are in
ot theme remove dusk                           # delete it and its image
```

`publish` prints the id, which is made from the name. A file that is not a theme is refused with the key or the line that is
wrong. `--image` takes a JPEG, PNG or WebP of at most 10 MiB; without it, a theme that is replaced keeps its image.
`list --json` is for scripts.

### From an agent

`ot-mcp`'s `themes` toolset has `list_themes`, `get_theme`, `publish_theme` and `set_theme`, so "give OpenThrottle a
solarized theme" works in a thread on any agent that takes MCP servers. Publishing or setting one
needs **Full access**: the thread's, in its message box, or for an agent you connected yourself, its access in Settings ›
Connected agents. With less, an agent can list and read themes, and is told why the rest is refused. A loop run and a
delegated chat do not have the toolset unless it is added.

A paired device needs the `admin` scope to publish or remove a theme or set the default.

### Undoing a theme

- **Switch back:** pick another theme in Settings › Appearance or with ⌥⌘A. From a shell, `ot theme set openthrottle`
  is the app's own colours, and any id from `ot theme list` works.
- **`ot theme clear` does not switch back.** It only stops desktop apps that have not switched yet from doing so.
- **Delete it:** `ot theme remove <id>`. An app still in it shows the app's own colours, and
  the default is cleared if it was this theme.
- **A theme that hides the app:** see [When it goes wrong](#when-it-goes-wrong).

## Custom CSS

### What it applies to

The CSS of the theme on screen goes on the app's own page, after the app's stylesheets. With a
different theme for light and for dark, only the one on screen has its CSS applied. It does not reach
agents' visuals, MCP Apps, web pages in the Browser pane or the text a terminal draws.

### What to select

These `data-slot` values are supported and stay. **Class names, element ids and the order of elements
are not**: they change without notice.

| Slot | Part |
| --- | --- |
| `sidebar` | The sidebar, and Settings' own list of pages. A narrow window's bottom tab bar |
| `header` | The bar at the top of a page, with its title and actions |
| `conversation` | The scrolling part of a thread |
| `message` | One message. `data-from` is `user` or `agent`; an agent's reply can be several |
| `composer` | The message box with its controls |
| `permission-card` | An agent's request to do something |
| `secret-card` | The card of a secret the agent waits for |
| `details` | The details column, or its sheet in a narrow window |
| `terminal-panel` | The terminal panel |
| `settings` | A page of Settings |
| `button` | A button with a frame. Not icon buttons, tabs, menu items or rows |

A page in a split view has its own `header`, so a slot can be on screen more than once.

```css
[data-slot="message"][data-from="user"] { font-style: italic; }
[data-slot="button"] { border-radius: 0; }
```

Colours are the variables the theme sets, such as `var(--ot-color-surface)` and
`var(--ot-color-tone-active)`: `--ot-color-` and a colour's name in the file.

### One scheme only

The root element has `data-appearance="light"` or `data-appearance="dark"`: what is on screen, whether
the system chose it or Settings did. Use it, not `@media (prefers-color-scheme: …)`, which only knows
the system's choice.

```css
[data-appearance="dark"] [data-slot="header"] { border-bottom-color: transparent; }
```

### What is refused

A theme's CSS loads nothing. A theme with any of these does not save, import or load, and the error
names the line:

- `@import`
- `url()` with anything but a `data:` URL or an `#id`
- `image-set()`, `image()`, `src()` and the `filter()` image function
- `</style`, even in a comment
- more than 64 KiB, or blocks nested more than 64 deep

Escaped spellings count as the same word. The app's page also has a policy that blocks styles, images
and fonts from the network, whatever asks for them.

## Background image

A theme can have one JPEG, PNG or WebP image, up to 16 MB: a file beside the theme's in `app-themes/`, with the
same base name (`nightfall.jpg` by `nightfall.json`). Choose and remove it in the theme editor. Its bytes say
what it is, not its extension. An export is the JSON alone, so it leaves the image out.

A theme **without CSS** shows it behind the conversation, covering it and centred, under the background colour.
`imageOverlay` in the file says how much of that colour, from 0 (none) to 100 (the image is hidden). Left out, it
is the least from 85 at which text reads at 4.5:1 on any image.

A theme **with CSS** places the image itself:

```css
[data-slot="conversation"] {
  background:
    linear-gradient(rgb(0 0 0 / 80%), rgb(0 0 0 / 80%)),
    var(--ot-theme-background-image, none) center / cover no-repeat;
}
```

`--ot-theme-background-image` is a `url()` that is good only while the app shows the theme, and is not set when
the theme has no image. `--ot-theme-image-overlay` is the percentage.

## When it goes wrong

Press ⌥⌘A (Ctrl+Alt+A on Windows and Linux). The theme picker opens with no theme CSS applied, so
another theme can be chosen even when the current one hides the whole app. Opened while a theme is
being edited, it leaves that theme's CSS off until you turn it on again in the editor.

An iPhone or iPad needs a keyboard for that. Without one, CSS typed in the editor goes when the app is closed and opened again,
as it is not saved yet. A theme from a paired computer goes with `ot theme remove <id>` there. A saved or imported theme of
the device's own that hides the whole app has no way out but a keyboard or deleting the app, so read the CSS of a file you
did not write before importing it there.
