# Project config

A repository can commit four files in `.openthrottle/` that tell OpenThrottle how to work in it.
Each is optional and independent of the others. This page says what each file is for, and
describes `project.json` in full.

| File | What it is for | Read from | Approval |
| --- | --- | --- | --- |
| `project.json` | What everyone who clones the repository starts with: shared actions, where new threads start, worktree defaults, an icon | the primary checkout | each action |
| `worktree.json` | The commands that make, set up and clean up a worktree ([the contract](../skills/ot-worktree/references/contract.md)) | `create` and `remove`: the primary checkout; `setup` and `teardown`: the worktree | each command or list |
| `ot-loop.json` | What a loop runs: `setup`, `validation`, `finalValidation`, `verify`, and its turn and cost limits | the primary checkout | each command list |
| `browser.json` | The sites a loop run's browser may open ([Loop runs](browser.md#loop-runs)) | the primary checkout | the list of sites |

Commands in `worktree.json` and `ot-loop.json` run with `sh -c`, on Windows in the `sh` of Git for
Windows; an action runs in a terminal, with the user's shell ([which shell runs what](windows.md#which-shell-runs-what)).

The **primary checkout** is the repository folder itself, not a worktree of it. An agent that edits
one of its files in a worktree changes nothing until the change reaches the primary checkout.

The `setup` list of `worktree.json` runs when otd makes a worktree and again when a thread or a loop
reuses one. A loop also runs it after its own rebase moved the branch, before the next task or the
final validation, so that generated files match the new tree. Its commands must be safe to repeat.
After a rebase, a list that is not approved or that fails is reported in the plan's output and the
loop goes on; the final validation decides. The `setup` list of `ot-loop.json` runs once, when the
loop starts or resumes.

Each file may be at most 64 KiB, and a symlink that leads out of the checkout is refused.

## Schemas

Each file has a JSON schema in [`schemas/`](../schemas). Name it under `$schema` and an editor
completes and checks the file; OpenThrottle ignores the key. The addresses are
`https://raw.githubusercontent.com/OpenThrottle/apex/main/schemas/<name>.schema.json`, where
`<name>` is `project`, `worktree`, `ot-loop` or `browser`.

## project.json

```json
{
  "$schema": "https://raw.githubusercontent.com/OpenThrottle/apex/main/schemas/project.schema.json",
  "icon": "assets/logo.png",
  "defaultThreadMode": "worktree",
  "worktree": { "startFromRemote": true, "submodules": "top" },
  "actions": [
    {
      "name": "Dev",
      "command": "pnpm dev",
      "previewUrl": "http://localhost:3000",
      "openPreview": true,
      "stopOnSettle": true
    },
    { "name": "Clean", "command": "cargo clean", "runOnSettle": true }
  ]
}
```

Every key is optional, except that an action needs a `name` and a `command`.

| Key | Value | Meaning |
| --- | --- | --- |
| `$schema` | text | For editors; ignored |
| `icon` | path from the repository's root | The project's picture: a PNG, JPEG or WebP inside the repository, at most 512 KB (no SVG). Shown when the project has exactly one repository and no uploaded picture |
| `defaultThreadMode` | `checkout` or `worktree` | Where a new thread starts: in the repository's checkout, or in a new worktree |
| `worktree.startFromRemote` | `true` or `false` | Start a new worktree from the remote's copy of the base branch instead of the local one. A base you name yourself, such as a branch or a pull request, is not affected |
| `worktree.submodules` | `none`, `top` or `recursive` | Which submodules to initialise in a new worktree |
| `actions` | list, at most 50 | Shared actions, beside each user's own |
| `actions[].name` | text, at most 80 characters | What the action is called. Unique in the file, ignoring upper and lower case |
| `actions[].command` | text | The shell command, run in a terminal in the thread's checkout. It may span lines |
| `actions[].runOnSettle` | `true` or `false` (default) | Run it when a thread settles: [below](#when-a-thread-settles) |
| `actions[].stopOnSettle` | `true` or `false` (default) | Stop its terminals when the thread that started them settles: [below](#when-a-thread-settles) |
| `actions[].previewUrl` | `http` or `https` address | Where what it starts is served. The action and its terminal then show **Open** |
| `actions[].openPreview` | `true` or `false` (default) | Open `previewUrl` by itself once it answers, for up to 60 seconds after the action is run ([details](browser.md#running-dev-servers)). Without a `previewUrl` it does nothing |

**A mistake costs only itself.** A bad value, a repeated name, an action past the fiftieth or an
unknown key is left out, and the rest of the file works. The repository's page lists each one as a
warning, under **Shared by this repository**. A file that is not valid JSON gives nothing, with one
warning.

**Nothing watches the file.** otd reads it each time it lists or runs actions, makes a worktree or
lists projects. The app asks again when you open a thread, the repository's page or the command
palette, and when its window gets focus.

### Which value wins

For `defaultThreadMode`, `worktree.startFromRemote` and `worktree.submodules`, the first of these
that has a value decides:

1. the repository's setting, in Settings › Worktrees
2. the setting of the project it is in, on the same page (in several projects, the first by name)
3. the setting for all repositories, on the same page
4. `project.json`
5. the built-in default: `checkout`, `true` and `none`

Settings says **From .openthrottle/project.json** when a value comes from the file, and the
repository's page says for each one whether it is in use or overridden.

`defaultThreadMode` only fills in the composer's worktree picker for a new thread; what you pick
there wins. With several repositories the first one's value decides, and a repository that cannot
take a worktree stays on its checkout. Threads started by agents, automations and loops do not use it.
The two `worktree` values apply to every worktree otd makes: for threads, automations and loops.

The other worktree settings are personal, so the file cannot set them: where worktrees go, how their
branches are named, sparse checkout, fast clone, preparing a worktree while you type, and when
worktrees are deleted.

### Shared actions

Shared actions follow your own in the thread's details, the command palette and the composer's `/`
menu, marked **Shared**. They are not copied: edit the file and the action changes.

- **Your own wins.** An action of yours with the same name, ignoring case, replaces the shared one.
- **Hide** one you do not want, on the repository's page. An approved action still runs when a
  thread settles while it is hidden; revoke it to stop that.
- **Shortcuts are yours.** Set one on the repository's page. The file cannot hold any.

The settle and preview options are also in the form for your own actions.

### Approval

A shared action is a shell command from the repository, so it runs only after you approve it: from
the question the app asks when you run it, or on the repository's page. The approval covers the
command, `runOnSettle`, `stopOnSettle`, `previewUrl` and `openPreview`. Change any of them and the
action must be approved again. otd compares them when the action is about to run, also when you
restart its terminal and when a thread settles.

- The approval covers the command's text, not the scripts it calls.
- Only the app on otd's own machine can approve, revoke, hide or set a shortcut. A paired device can
  run an approved action if it has terminal access. Agents can do none of this.
- **Revoke** takes an approval back. One you do not revoke outlives the action: if it leaves the file
  and comes back unchanged, it is still approved.
- Your own actions need no approval, and neither do the settings and the icon, which run no command
  of the file's. `worktree.submodules` does make git fetch from the addresses in `.gitmodules`.

### When a thread settles

It makes no difference how the thread settled: by hand, in bulk, after being offline, for being idle,
or because its pull request merged. The actions below, your own and approved shared ones, are
handled once each time it goes from active to settled. Settling cancels nothing: if a turn is
running, they wait for it to end, and if the thread is active again by then, nothing happens.

**`stopOnSettle`** comes first. It stops the action's terminals that were started from that thread,
and no others. While another active thread works in the same checkout, the stop waits.

**`runOnSettle`** then runs the action in each of the thread's worktrees:

- Only in a worktree otd manages, never in the repository's own checkout.
- Not while another active thread or an unsettled plan run uses the worktree. The action is dropped,
  and runs when the last thread there settles.
- One at a time across the daemon, in the order the actions are listed, for at most 10 minutes each.
- When it succeeds, its terminal closes. When it fails or runs out of time, the terminal stays and a
  notice names the action and the thread, which stays settled.
- One cut off by a restart of otd is reported as failed and not run again.

Worktree cleanup leaves a worktree, its packages and its build output alone while such an action is
waiting or running in it. A preview
does not open for an action run this way.

## In the code

| What | Where |
| --- | --- |
| The parsers | `crates/git/src/{project_config,custom_worktree,loop_config,browser_config}.rs` |
| Parsers against schemas | `crates/git/src/schema_tests.rs`: a key in one and not the other fails |
| Listing and approving shared actions | `crates/service/src/shared_actions.rs` |
| Settling | `crates/service/src/settle_actions.rs`, `crates/store/src/chat_settle_actions.rs` |
| The preview's wait | `crates/service/src/preview_probe.rs` |
| The icon | `crates/git/src/project_icon.rs`, `crates/service/src/project_icons.rs` |

A new key goes in the parser, the schema and the table above.
