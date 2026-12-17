# Project and plan context

Context is reference material fed into a plan's prompts: specs, designs and threads. This page
holds what the code does not say at a glance: the sources, who owns an item, and how a visual
reaches an agent. Plan `01a27cfe` built the visual source and plan-owned items.

## Kinds and sources

An item has a **kind** (`spec`, `design`, `thread`) and one **source**:

| Source | What it holds | Kinds |
| --- | --- | --- |
| `authored` | markdown stored in OT; a `design` may also carry an image (PNG, JPEG or WebP, up to 2 MB) | spec, design |
| `repoFile` | a path in a repository, read from each run's own worktree | spec, design |
| `url` | the page's text, snapshotted when added | spec, design |
| `thread` | an agent's summary of a chat | thread |
| `visual` | a kept `show_visual` HTML, by id (`visuals` table), so the HTML is stored once | design |

## Owners

Every item has exactly one owner:

- **Project-owned.** Feeds its plans by default or not (`feedsPlans`); each plan can include or
  exclude it. Shown on the project's context list and in search.
- **Plan-owned.** Always reaches its plan and no other. Stays out of the project's list and search,
  is deleted with the plan, and works for a plan with no project. `feedsPlans` is always off.
- **Promote** moves a plan-owned item to the plan's project and includes it in the original plan
  (app: "Move to project"; `ot plan context promote <plan> <item>`). Users only; agents are refused.

## Visuals

Every `show_visual` is kept in `visuals` and its result names an `ot-visual:<sha>` id. Older ones
are backfilled from their chat events when `otd` starts. A visual is fixed when attached: a revised
visual later in the thread is a new row and must be attached again.

Attach one from:

- **The app:** "Attach to plan…" (paperclip) on a visual in a thread; creates a plan-owned item.
- **MCP:** `add_project_context_item` with `planId` or `projectId` as owner and one source:
  `visual` (`ot-visual:<id>`), `chatId` with `toolCallId`, or `image` (a file path).
- **CLI:** `ot plan context add <plan> --visual <ref>` or `--image <file>` (plan-owned);
  `ot project context add … --visual <ref>` or `--image <file>` (project-owned). `<ref>` is
  `ot-visual:<id>` or `<chat>#<tool call id>`.

The app draws a visual in the same sandboxed frame and design tokens as the chat, on the plan page
and on the project's context list (project-owned items only). Image designs draw as images.

## What an agent gets

HTML is never inlined in a prompt. For each visual or image design the loop writes, into the run's
worktree under `.openthrottle/context/`: `<slug>.html` and a rendered `<slug>.png` (the image
itself for an image design). The folder holds a `.gitignore` containing `*`, so nothing in it is
committed, and it is removed when the run settles. The prompt lists each file's title and path and
says to Read the PNG when the task touches the design. The PNG is rendered on macOS only; elsewhere
the agent gets the HTML. `get_plan_context` lists the files when its `OT_PLAN_ID` matches the plan.

## Not covered

PDFs and other files. Designs come from a visual or an image.
