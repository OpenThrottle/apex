# `cargo xtask verify-app`: scenarios and how to add one

A loop run's prompt already says when to run `cargo xtask verify-app` and where its screenshots go
(`OT_SCREENSHOT_DIR`, recorded on the task for you). This page holds what the prompt does not: the
scenarios and how to add one. Outside a loop run, pass `--out <dir>`:

```bash
cargo xtask verify-app list                                   # the scenarios
cargo xtask verify-app review-round-trip --out /tmp/shots     # build, run, capture
cargo xtask verify-app changes-tab --out /tmp/shots --no-build
```

It builds `otd` and `ot-app` from this worktree, drives a seeded sandbox (`/tmp/ot-verify`, fresh
each run) with no real agent, and exits non-zero naming the step that failed.

Some of the scenarios (`cargo xtask verify-app list` prints all of them):

- `repository-rules`: a thread whose (scripted) agent asks to run a command (`{askchat}` in a
  script starts it): its card with Always allow in this repository, the scopes that row opens
  (`permissionrow:3`), the rule saved (`permissionkey:5`), the agent's second request answered by
  it, and the rule listed with Revoke in Settings › Permissions.
- `ask-scroll`: a permission card and a question taller than the window (`send:scripted-ask-tall` asks 10 s and 20 s after it,
  `send:scripted-ask-tall <NAME>` for a secret instead) in one scroll with the thread: one arriving while the user reads further up,
  one at the bottom, then keys on a card out of view, Show request and typed text kept. Its steps are
  `askcard:<scroll=<px>|still|shown|away|whole|open|show|focused|up|down|enter|type=<text>|typed=<text>>`, explained in
  `crates/app-core/src/script.rs`; `still`, `shown`, `away`, `whole`, `focused` and `typed` fail when it is not so.
- `ask-scroll-dock`, `ask-scroll-review`, `ask-scroll-phone`: the same cards in the plan chat's dock on a task's page, beside a thread's
  changes, and, with a secret's card, in a paired client at phone width.
- `unanswered-request`: a scripted thread's permission request (`{unansweredchat}`) and another's question
  (`{unansweredquestion}`), closed in the sandbox's database as an automation run's are when nobody answers: the line each leaves.
- `secret-request`: a thread whose agent asks for four secrets (`{secretaskchat}` starts it; it calls the turn's own
  `ot-mcp`, with a fake `op` in place): the card, a value typed, shown and saved (`secretcard:<type=<text>|reveal|check|save|decline>`),
  a 1Password reference refused and one saved, one declined, one left when the turn stops, then the lines, the thread's
  details, and Remove on each (`secretcard:remove` on the line, `secretcard:removefile` in the details).
- `pasted-keys`: made-up API keys pasted into a scripted thread's composer (`pastekeys:<one|mix|again|plain>`), their chips worked
  (`pastedkey:<n|name=<text>|reveal|replace|secure|secureall|asis|confirm|remove>`), then a new thread started with one.
- `add-secret`: a secret added by hand, with a fake `op`: `/secret` from the `/` menu, from the + menu (`plusmenu`) and from ⌘K, and the sheet worked
  (`secretsheet:<plus|slash|command=<text>|name=<text>|value=<text>|reveal|check|add|cancel>`): a `/secret NAME value` cleared from the message, a
  name corrected, a value and a 1Password reference added, in a thread and with a new thread's first message.
- `add-secret-phone`: that sheet in a paired client at phone width, as in the iOS app.
- `pasted-key-card`: a key pasted while the agent waits for a secret: in the card's field, then a second one as a chip.
- `secret-request-offline`: that card with a value typed when the daemon goes away: nothing is sent, then or later.
- `secret-request-phone`: that card in a paired client at phone width, as in the iOS app, from the Needs you sheet.
- `branch-naming`: Settings › Worktrees' branch naming: the examples under each mode (`branchnaming:<generated|semantic|custom|staticPrefix>`),
  a prefix (`branchprefix:<text>`) and the custom instructions (`branchinstructions:<text>`), then a thread started in a
  new worktree (`worktreemenu`, `targetpick:1`) whose details show the `fix/` branch the scripted text model named.
- `sparse-checkout`: Settings › Worktrees' Sparse checkout (`worktreesadvanced` opens the group, `sparsepatterns:<path>`
  commits it, `startfromremote:<on|off>`): a path outside the repository refused, the fixture's own `.sparse-checkout`,
  then a thread in a new worktree with only `src` in its Files view, and one made with a missing file: every file, and
  the notice why.
- `fast-clone`: Settings › Worktrees' Fast worktree clone turned on (`worktreesadvanced`, `fastclone:<on|off>`), a
  thread in a new worktree made that way with every file in its Files view, then Settings › Storage counting the cache.
- `prepare-worktree`: Settings › Worktrees' Prepare worktrees while you type turned on (`preparetyping:<on|off>`), a
  first message typed for a new worktree and left for a moment, then sent (`sendtap`): its thread on the branch it would
  have had without. The sandbox's otd log has `took over a prepared worktree`.
- `auto-pull`: a repository three commits behind an upstream in the sandbox: its page before, Settings › Source control's
  Automatically pull the default branch turned on (`autopull:<on|off>`), the page with the commits it got, then Pull now
  (`pullnow`) after a file git does not know was put in the checkout, and the reason it was skipped.
- `slim-worktree`: a thread in a new worktree that is then given an edit, `node_modules` and a tagged `target/`, and aged
  five days in the sandbox's database, with cleanup after two days (`inactivedays:<n>`): Preview cleanup
  (`cleanup:preview`) listing it as kept with what it would free, Clean up now (`cleanup:now`) with both rows, then the
  thread's notice that packages must be installed again.
- `mcp-skipped-notice`: a thread (`{mcpskipchat}` starts it) in a repository with five enabled MCP servers that
  cannot run: one collapsed "5 MCP servers were left out of this run" notice, opened (`mcpskipped`) to its two
  grouped lines with a link to each server's Agent setup.
- `secrets`: 1Password references with a fake `op` first on the daemon's PATH (`op-bin/op` in the sandbox; the vault
  `Locked` is locked, the item `Missing` does not exist, anything else reads as a made-up value). A thread
  (`{lockedmcpchat}` starts it) whose MCP server is left out with 1Password's reason; then the Linear key on
  Settings › Issues (`issuetracker:linear`, `credentialtype:<field id>=<text>`, `credentialcheck:<field id>`, `credentialsave:<field id>`)
  malformed, not found, found, and saved anyway while locked; the same page after the daemon restarts; and
  Settings › Secrets with each saved reference, its service account fields (`secretsmode:2`) and Refresh (`secretsrefresh`).
- `activity-visibility`: a thread with a thought, commands (one failing) and text between them
  (`{stepschat}` starts it) under each activity choice (`activity:<show-all|hide-successful|hide-all|zen>`):
  the header's View menu (`viewmenu`, `viewmenuitem:<n>`), Hide successful with its hidden-steps line opened
  (`hiddenline:<n>`), Hide all, Zen, and the choices in ⌘K.
- `tool-names`: a turn (`send:scripted-tools`) with a step of every kind and tools with long, short and malformed names: the
  live line, the rows at desktop, tablet and phone width and at the largest text (`toolrows` fails unless no column overlaps
  the next and a tool's argument is cut before its server, and that before its name), a tool's exact name in its opened row,
  then the card of an MCP tool and its settled line.
- `live-output`: a thread whose agent runs two commands (`{slowchat}` in a script starts it): the
  first, opened (`activitystep:<n>`), has printed nothing and shows only its time; the second's
  latest output lines follow it while it runs.
- `announcements`: Settings › Appearance, Accessibility: the screen reader Announcements choice at
  Status only, then Everything (`announcements:<status|messages|everything>`), then a thread.
- `backdrops-dark`, `backdrops-light`: what dims the page behind the command palette and a modal (the bug report), each
  closed by a click on it (`backdrop:<palette|modal>`), then the palette in the next scheme (the system's after dark, dark
  after light) and over a saved theme with a surface colour of its own.
- `themes-light`, `themes-dark`: Settings › Appearance's theme cards in each scheme: a card pressed (`theme:<id>`), which
  sets both sides, then a preview of one theme for light and of another for dark (`themeside:<light|dark>:<id>`), and a
  thread whose visual and terminal are in the theme of the scheme on screen.
- `theme-editor-light`: Settings › Appearance with a saved theme in use and a theme file that does not parse, then the
  theme editor (`themeeditor:<create|light|dark|haslight|hasdark|save|cancel|css|delete>`, `themefield:<name|css|token>=<text>`):
  a new theme cancelled, one saved and used, edited from its card's menu (`thememenu:<id>`, `menuitem:<n>`) with a second
  window following, exported to the sandbox's `saved` folder, and deleted while in use. The files are in the sandbox's
  `app-themes`.
- `theme-css-light`: a theme's own CSS ([themes.md](themes.md)): a saved theme's, in light and in dark
  (`appearancekey`), on a thread with an attached picture, then the people of the Issues page's Assignees filter (`issuefilter:1`); in the editor
  (`themefield:css=<text>`) an escaped `@import` refused with its line and CSS that hides the app, left with
  ⌥⌘A (`themekey`) and turned on again (`themeeditor:css`); a saved theme that hides the app left the same way.
  `remoteblocked` puts remote images, a stylesheet and a font in the page and fails unless its policy blocks each.
- `theme-image-light`: a theme's background image ([themes.md](themes.md)): a text file named `.jpg` refused in the editor
  (`imagefile:<path>`), an image chosen, its slider (`imageoverlay:<percent>`), a thread over it in light and in dark, the
  card's menu, then Remove image (`themeimage:remove`). `themeimage:<shown|same|none>` fails unless the page has an image, has
  the one of the last `shown` still, so nothing loaded it again after `accent:<hex>` and `textlarger`, or has none.
- `theme-publish-light`: a theme the sandbox's otd publishes ([themes.md](themes.md)), on Settings › Appearance: its file
  written in `data/themes` after a shot (`Sandbox::themes_after`), made the machine's default, edited, half written and
  mended while the app is in it; its CSS viewed and allowed (`themecss:<view|allow|allowcard>`), and asked about again
  after it changed; Nord chosen and kept over `daemon:stop` and `daemon:start`, then a new default.
- `themes-phone`: Settings › Appearance in a 390 × 844 window: the cards, a published theme and its CSS dialog, the picker
  opened with Change theme (`themechange`), the ⋯ menu, the editor with an image, Import theme, an export and the Delete
  question. `fitstouch:<selector>` fails when that part of the page scrolls or sticks out sideways, or a control in it is
  not a 44 px target, and names each one. Reveal a card before `thememenu`: a menu opened from a button out of view is too.
- `theme-import-light`: Import theme (`themeimport:<open|read|back|one|two|keep|replace|save|cancel>`) with the hand-written
  fixtures of `crates/themes/fixtures`, chosen by path (`themefiles:<path>+<path>`; `themepaste:<text>` types in the text
  field instead): a file and a pasted text that are no theme refused, a VS Code light and dark pair as two themes and as one, the same pair
  again with Keep both and Replace, a T3 Code export, then a file of a
  thread in the imported code colours, light and dark (`filedone` leaves its editor).
- `theme-picker`: Change theme and Change appearance in ⌘K, then ⌥⌘A from the composer and from the terminal
  (`themekey:<composer|terminal>`; none is the page): a theme previewed (`themepick:<down|up|enter|both|escape>`) and put
  back with Esc, one filtered (`themefilter:<text>`) and kept for the side on screen, one kept for both, then ⌥⇧⌘A
  (`appearancekey:<composer|terminal>`) with its toast.
- `copy-table`: a thread whose reply has a table of wide characters and emoji and one wider than
  the window (`{tableschat}`), the first copied as text (`tabletext:1`), the second as an image
  (`tableimage:2`). It writes to the real clipboard.
- `render-math`: a thread whose reply has math in every form, prices, a table and TeX that cannot be read
  (`{mathchat}`): as text, then typeset once Settings › Appearance's Render math is on (`rendermath`), a formula
  found by its TeX, and the whole reply selected.
- `panel-animations`: Settings › Appearance's Panel animations at 400 ms (`panelms:<ms>`), then a plan's details
  (`plandetails`), the sidebar, the terminal, a thread's details and a tab beside it opened and closed, each checked to have slid (`panelwatch`,
  `panelslid:<n>`), a quick double toggle, a command in the terminal counting how often it is resized, and the same at
  0 ms, where nothing slides.
- `broadcast-mode`: a thread with made-up emails, IP addresses, keys, passwords and prices in its title, commands,
  file and reply (`{secretschat}`): as it is, then with Settings › Appearance's Broadcast mode on (`broadcast`): the
  Threads list, the reply, the steps, a message pasted into the composer (`pastecomposer:<text>`, no commas), the file, all
  of it selected, the diff and a narrow window, then off from ⌘K. `broadcasting:<on|off>` fails unless the page hides something, or
  has nothing hidden left.
- `agent-feedback`: agents' reports about OpenThrottle on the fake forge: two cards in the thread that made them, one
  filed there (`agentfeedback:file=<n>`), then Settings › Diagnostics' Agent feedback with a third from the command line,
  one declined there (`agentfeedback:decline=<n>`), the third failing while signed out with Retry, and the thread again.
- `changes-tab`: the seeded task's Changes tab and its first file's diff.
- `step-diff`: a thread whose agent edited files: the activity line opened (`activityline:1`) with
  Open diff on each edit step, one on a file left unchanged (`stepdiff:4`) saying so, then one of a
  two-file step's files (`stepdiff:2`) opening the changes at it.
- `turn-changes`: the same thread's finished turn with its View changes (N files) link
  (`turnchanges:1`), opening the changes beside the chat on that turn's base.
- `auto-open-changes`: the edits thread on the chat alone, Settings › Threads' "Open changes when
  a turn edits files" turned on (`autoopenchanges:on`), then a new edit turn (`send:scripted-edits`)
  finishing: the changes open beside the chat on that turn.
- `files-view`: a thread's Files view beside the chat (`pane:filessplit`): the tree of its checkout,
  a file opened from a path (`fileopen:src/lib.rs`) highlighted with line numbers, Edit
  (`fileedit`) with the text changed (`filetype:<text>`, `\n` for a new line), Save (`filesave`),
  and Show ignored files (`fileignored`). `filedir:<n>` and `filepick:<n>` click the nth folder or
  file row of the tree.
- `file-download`: the Files view's Save a copy (`filecopy`) on an opened file: the copy lands in
  the sandbox's `saved` folder (`OT_APP_SAVE_DIR` stands in for the native save panel) and the
  toast says where.
- `file-quote`: the same Files view with lines picked by their numbers (`fileline:<n>`,
  `fileextend:<n>`): Quote (`filequote`) adds a path:range chip to the composer, and a comment
  (`filenote:<text>`, `filecomment`) adds a comment chip naming the file and line.
- `chat-commits`: a thread's Changes view on the Commits tab (`commitstab`): the list headed by its
  scope, the first commit opened read only (`commitpick:1`), then the next, older one
  (`commitstep:next`; `previous` goes back).
- `changes-find`: a thread's Changes view with its find bar (`changesfind`, `changesfindtype:<text>`,
  `changesfindnext`, `changesfindprev`, `changesfindclose`): matches marked across files, a folded
  file (`diffoptions:collapsed`) opened for its match, then the bar closed.
- `diff-options`: a thread's Changes view under View options (`diffoptions:<split|colourblind|hidewhitespace|collapsed>`,
  joined by `+`): unified, split, split in the colourblind palette, whitespace hidden with files
  folded, then split in a 520 px window, which draws unified.
- `select-text`: everything selected (`selectpage`) on the seeded plan, then in a thread with an
  agent reply: the highlight shows what ⌘C copies, with app chrome left out.
- `text-menu`: the text context menu in a thread: on a link in a reply (`linkmenu:2`), on a
  selected prompt (`selectmenu:1`), and both from the keyboard (`linkmenukey:2`,
  `selectmenukey:1`). `{linkchat}` in a script starts that thread.
- `text-menu-pages`: the same menu outside chats: on the seeded plan's description link
  (`pagelinkmenu:1`) and text, its task's description link, and a line of the run's output
  (`pageselectmenu:<n>` after `paneltab:1,fullrun`).
- `push-hooks`: a repository with a `pre-push` hook: the permission card of an agent's
  `git push` naming it, then Ship all (`shipall`) asking before it runs.
- `model-picker`: the Threads tab's composer with its model picker open (the `modelpicker` step).
- `model-picker-room`: that picker on a new thread in windows of several sizes: beside its chip at 930 × 440, below, over the
  composer, the tight layout, one so short that the panel scrolls, and above in a thread; its effort stepped with the arrow keys,
  a model with a fixed effort, an agent not set up, and a search with no match. `modelsearch:<text>` types in it,
  `modelpick:<agent n|first|notready|setup|clear|effortleft|effortright|close>` works it, and `modelpanel:<side>:<full|tight|sheet>:<rows>`
  fails unless it is on that side (`below`, `above`, `right`, `left`, `over`, `sheet`) in that layout, with that many models in
  view and nothing outside it.
- `model-picker-touch`: the same on touch screens, which `popovertouch` stands in for: a tablet's 36 px rows, a phone's sheet with
  pills, and the sheet on an on-screen keyboard (`popoverkeyboard:<px>`) while searching, with every target 44 px tall.
- `anchored-popovers`: the other popovers that open from their own button, in a 930 × 440 window, each checked by
  `popoverfits:<selector>` to be wholly in the window and to hold its content: the plus menu and a tip over it, access, folders,
  worktree, a project filter, a setting's layers and a pull request filter.
- `folder-picker`: a new thread's folder picker (`targetsopen`) over two repositories whose folders have long names: one picked,
  the next highlighted and ticked by key (`targetkey:<up|down|space>`), searches by branch and by path (`targetsearch:<text>`), a row
  ticked (`targetpick:<n>`, the picked ones counting first), Start here (`targetstart:<n>`), the limit, and names cut in a 340 px window.
- `folder-picker-touch`: the same on touch screens: a tablet's 44 and 52 px rows, a phone's sheet, and a search on its keyboard.
- `default-access`: Settings › Permissions (`permissions`), a repository picked in its scope bar
  (`permissionscope:<n>`) and given Auto (`defaultaccess:<mode>`), then a new thread's (`newthread`) access
  popover (`accessmenu`) saying where the mode came from.
- `thread-defaults`: Settings › Threads (`settingspage:threads`) at All repositories, a project given a
  default agent (`defaultagent:<id>`, `defaultmodel:<id>`, `defaulteffort:<id>`) and automatic resume,
  its repository inheriting them, a new thread there starting on that agent, then a default agent this
  computer does not have and the new thread's line saying it starts on the device's choice.
- `agent-switches`: Settings › Agents (`settingspage:agent-clis`) at All repositories, Claude Code turned
  off for a project (`settingsswitch:2`) and its repository following it, then a thread on that agent
  saying why it cannot send, with Continue with another agent, and the model picker without it.
- `project-settings`: a project's page with its Settings link (`projectsettings`), which opens the
  scoped pages on it: the scope bar's popover (`scopepicker`, `scoperow:<n>`), a worktree switch
  (`settingsswitch:<n>`), a default permission mode and draft pull requests set for the project, all
  on its repository as "From project Verification fixture", its Issues page on the same scope, then
  the project's Reset to defaults (`scopereset`).
- `project-pin-archive`: a second project (`newproject:<name>`) pinned with ⇧⌘P (`pinkey`; `pinkey:<n>`
  on the Projects list's nth row) in the Plans project filter (`projectfilter`, `poparrow:<n>` and
  `poppick:<n>` in it), then first under Pinned in the Projects list, ⌘K, the Threads filter and
  its Project sections; the fixture project's More actions (`moremenu`, `moreitem:<n>`) with Archive,
  the dialog counting the automation that keeps running (`archiveproject`), the lists without it, its
  thread still open, the Archived tab (`projectstab:4`) and Unarchive (`unarchiveproject`).
- `setting-layers`: the inheritance inspector of a scoped setting's layers button (`layers:<key>`, as
  `layers:sourceControl.draft` or `layers:worktrees.deleteMerged`): draft pull requests set at All
  repositories, a project and a repository with each value shown, the project's row picked
  (`layersoverride:<n>`) moving the scope bar there, Reset all (`layersreset`, once to ask and once
  to confirm), Escape (`layersescape`), then a worktree setting's and the default agent's.
- `settings-environments`: the environment choice in front of the scope bar (`envpicker`,
  `envrow:<n>`), with a linked machine (`studio`) and one nothing answers on (`attic`): `studio`'s own
  repositories and a switch set there, then All environments with `attic` named as skipped, the
  switch Mixed, its machines by value (`layers:<key>`), Apply to all (`applytoall:<n>`), and the
  Threads and Worktrees pages.
- `threads-list`: the Threads list, its icon toolbar and status-only rows.
- `threads-find`: a thread on a branch of its own with a pull request (`{findchat}` starts it):
  the Threads filter (`threadfiltertype:<text>`) finding it by part of its branch, by `#42`, by the
  pull request's URL and by the project's name, then the Search tab and ⌘K by its branch and `#42`,
  each hit's detail line naming the field that matched.
- `threads-groups`: two groups made (`newgroup:<name>`) and filled (`rowgroup:<row>:<group>`), the
  second pinned (`pingroup:2`) so it comes first, the other's header menu (`groupmenu:2`) with its
  note and Mark all read, Settle all and Archive all, then Archive all asking with the count
  (`groupmenuitem:3`) and confirmed (`grouparchiveconfirm`).
- `threads-regenerate-title`: a thread with a finished turn, its row menu with Regenerate title (`E`), chosen with no generator signed in: the failure toast with its reason and Retry.
- `updates`: Settings › Updates (`settingspage:updates`): the app and otd versions, the track picker and the update card
  (`shot:updates`), Nightly picked (`updatetrack:nightly`, which writes `updates.track` and re-checks), then Check now
  (`checkupdates`). The sandbox's otd is an unstamped dev build, so its feed is never reached: the card shows the
  failure a check gets, not a release.
- `licenses`: Settings › Updates' Open source licences row (`license:page`) and the page it opens: the list, filtered
  by part of a crate's name and by MIT (`license:filter=<text>`), then with the daemon stopped one licence's full text
  (`license:open=<name>`, `license:close`), and Settings search finding the page.
- `updates-waiting`: the same page while an update waits for the commands of automations that are running: the card names
  them and offers Install now anyway. It shows the app's demo data (`OT_DEMO_UPDATE=waiting`), as installing needs a
  signed release.
- `welcome`: the Welcome page on a data folder that has not dealt with it: the agents, projects with past sessions, the command-line tools linked into the sandbox (`welcomeinstall`; `OT_APP_CLI_DIR` keeps the real PATH and agent configs untouched), the pairing code (`welcomepair`), then Finish (`welcomenext`, `welcomeclose` skips). The daemon sees only a stub `cline` and no sign-ins, so the agents step shows installed and missing ones.
- `update-everything`: Settings › Updates with a linked machine (`studio`) and one nothing answers
  on (`attic`): Nightly picked and sent to them, then Update everything (`updateeverything`) with a
  line for this computer, each agent CLI and each linked machine. Both daemons see only a stub CLI.
- `host-notice`: a low-disk notice (the sandbox's `host.noticeThresholds` set to 100% free): its toast with
  Reclaim and Open Storage, then Settings › Storage.
- `retention`: a thread that names two recordings, one 40 days old (`{recordingchat}` starts it), then Settings › Storage
  with recordings kept 30 days (`keeprecordings:<days|off>`) and logs 2 (`keeplogs:<days>`), each asking first with what
  it deletes (`keepconfirm`), and the thread saying the old recording was removed.
- `keep-awake`: Settings › General's Keep this Mac awake: off, turned on (`keepawake` presses the switch; the sandbox's otd
  runs the real `caffeinate` until it stops), disabled while the daemon is away, on again once it is back, then off.
- `run-status-light`, `run-status-dark`: a plan run's page (`runstatus:<open|close|escape|branch|copied|focused|refresh>`): the
  status button's details as a popover, the branch copied with its check, a pull request opened, a late heartbeat while the
  details are open, 760 px and 390 px wide (the sheet, the more menu), offline, finished and failed. The run is changed in the
  sandbox's database between shots (`RUN_STATUS`). `fitstall:<selector>` fails unless each control there has a touch area
  44 px tall that no other control covers, whatever height it is drawn at.
- `diagnostics`: Settings › Diagnostics (`settingspage:diagnostics`) with a terminal open behind it: the Privacy
  note, the resource charts, the processes with Stop asking first (`diagnostics:<stop=<n>|cancelstop|confirmstop>`), recent failures
  and a logged one opened in the log (`diagnostics:logfailure`), the log paused (`diagnostics:pause`), the traces,
  then an export address nothing listens on saved and tested (`diagnostics:url=<text>`, `diagnostics:test`).
- `power`: Settings › General's Power section: Keep awake while agents work turned off (`turnsawake`), Battery saver
  and Performance chosen (`powerprofile:<performance|balanced|batterySaver>`) with the state now beside them, then
  Settings' search for battery (`settingssearch:<text>`). The state shown is the real Mac's.
- `storage-reclaim`: Settings › Storage (`settingspage:storage`): the sizes (`shot:storage`), then Reclaim pressed (`reclaimstorage`) and its toast.
- `storage-measuring`: the same page while a clone cache too big to measure in time is walked (`/System` stands in for it):
  the database's sizes at once and `Measuring…` for the folders (`shot:measuring`), then the cache as `at least` its size,
  which stays while it is measured again.
- `storage-errors`: that page with a table of the sandbox's database renamed away, so the sizes cannot be read: `Measuring…`,
  the failure with Try again (`retrystorage`), Refresh (`refreshstorage`) failing with the sizes kept, a refused Reclaim
  with its own error, then the sizes' error gone once they are measured again.
- `devices-settings`: Settings › Devices (`settingspage:devices`) on the sandbox's made-up devices (`otd --devices fake`):
  each kind ready, Agents can use devices turned on (`agentsusedevices`), then the daemon back (`daemon:stop`,
  `daemon:start`) as on a machine with no Android SDK: the switch still on, what to install, and Check again (`checkdevices`).
- `devices-ssh`: Settings › Devices' other machines on made-up ones (`crates/devices/src/fake.rs`): `me@studio` written into the
  field (`devicesource:<host>`), tested (`devicesourcetest`) and added (`devicesourceadd`), `attic`, which goes away once it was
  listed, and `locked`, which accepts no key, tested; then the Devices pane with the studio's devices and the attic's offline,
  and the studio's iPhone 17 with the notice about localhost. `devicesourceremove:<n>` presses the nth machine's Remove.
- `devices-versions`: Settings › Devices' Versions on made-up machines: `me@studio` and `nowhere` added, Check versions
  (`checkdeviceversions`) with an older helper on this computer's phone, then its Update now (`updatedevicehelper:<n>`, the
  nth Update now or Install now).
- `devices-switch`: the message box's Devices switch: disabled while Agents can use devices is off, with where to turn that
  on in its tooltip, then the setting on (`agentsusedevices`) and the switch pressed (`threaddevices`).
- `devices-pane`: the fixture thread's Devices pane (`pane:devices`, `pane:devicessplit`) on the same devices: the list,
  the running iPhone 17 attached to (`devicepick:1`), dragged (`devicedrag:`) and typed on (`devicetype:`), the stopped
  iPhone 17 Pro started in a second tab (`devicenew`, `devicepick:2`), beside the chat, the first tab closed
  (`deviceclose:1`), then the daemon back with no Android SDK: the kept tab offering Start and the list saying what to
  install. What reached the devices is in the sandbox's `devices.log`.
- `devices-remote`: that pane in a paired client of the daemon, as a phone or another computer is: the list, where a device
  that is off can only be started on the daemon's computer, the running simulator watched, dragged and typed on, then the
  same in a 390 × 844 window.
- `devices-toolbar`: that pane's toolbar (`devicetool:<home|back|recents|rotateLeft|rotateRight|fold|unfold|threeD|tools|float|powerOff>`):
  the iPhone 17 with Back disabled and its tooltip (`hover:.dp-tool[data-tool=back]`), turned, in the 3D view and
  dragged (`devicedrag:`), Power off asking (`devicepoweroff:<yes|no>`) and the device off; then the foldable emulator,
  turned and folded.
- `devices-tools`: that pane's Tools drawer (`devicetool:tools`): the iPhone 17's settings, with what a simulator lacks
  disabled and why, Inspect app (`deviceinspect`) with an element outlined (`deviceelement:<n>`), dark mode and VoiceOver
  (`deviceswitch:<setting>`), a text size (`devicechoose:<textSize|orientation>=<value>`), a place (`deviceplace:<n>`), a
  permission (`devicepermission:<n>=<grant|revoke|reset>`) and a test push (`devicepush`); the drawer under the screen
  beside the chat; then the phone's, with its orientation and network. What reached the devices is in `devices.log`.
- `device-float`: a thread whose agent (the scripted driver, with devices on) opened the iPhone 17 and the phone through
  `ot-mcp --devices` (`{devicechat}` starts it): the one it opened last floating over the chat, touched (`devicedrag:`), handed back
  (`devicefloat:control`), in a corner (`devicefloat:corner:top-left`), dragged to the next (`devicefloat:drag`),
  collapsed (`devicefloat:collapse`), docked (`devicefloat:dock`), floated with the toolbar (`devicetool:float`) and
  closed (`devicefloat:close`); then a 390 × 844 window with the button above the composer (`devicebutton`) and the device.
- `device-docked`: the same thread with Settings › Browser's Agent tabs on the pane: the Devices pane opens by itself.
- `agents-update`: Settings › Agents (`settingspage:agent-clis`): each CLI's version, how it was installed, its update line and an Update button, or how to update it where apex has no command (the real agents on this machine; the button is not pressed).
- `title-style`: Settings › Models, Background text with its Title style field.
- `threads-project`: the Threads list grouped by Project (`grouping:project`): the project's section
  with its badge, thread count and New thread button, then collapsed (`projecttoggle:1`).
- `thread-find`: a Zen thread with the find bar (⌘F): "clippy" is only in a hidden step, which opens with the match marked; "linter" marks words in the reply; Esc folds the step back (`threadfind`, `threadfindtype:<text>`, `threadfindnext`, `threadfindprev`, `threadfindclose` drive the model; `threadfindkey`, `threadfindreturn`, `threadfindshiftreturn`, `threadfindesc` send the real keys: ⌘F from the composer, then Return, ⇧Return and Esc in the field).
- `search-archived`: a thread whose scripted reply says "buffering the whole input"
  (`{archivedchat}` starts it) archived from the Threads list (`archivechat:<title>`): the Archived
  tab (`chattab:archived`) finding it by its reply in the filter's Messages mode
  (`threadsearch:<text>`), the Search tab leaving it out, then with Include archived on
  (`searcharchived`) marking it Archived with Unarchive, ⌘K leaving it out
  (`palettekey:escape` closes it), and Unarchive (`searchunarchive:<n>`) dropping the mark.
- `usage-consent`: the Usage page before anyone said what may be read, asking about the two (stub) agents; Skills saying
  that history is off; Codex put off and Claude Code allowed (`usageconsent:<agent>=<allow|deny>`), its usage showing at
  once; then Settings › Agent CLIs' two switches per agent, with Claude Code's history turned off
  (`usageswitch:<history|limits>-<agent>`) and the Usage page keeping what was read.
- `usage-unpriced`: the Usage page over made-up calls, the last days' mostly on models with no price:
  the note naming the models left out, and the chart's note that the cost is incomplete.
- `usage-hover-dark`: the Usage chart over those calls, the pointer swept across it and back (`usagechart:<from>-<to>`, in
  percent of its width), taken off it, stepped with the arrow keys and closed with Escape (`usagechart:<leave|left|right|escape>`),
  for Cost and Tokens (`usagechart:<cost|tokens>`): no day left behind may have a gap in the fill, the line or the grid.
- `usage-prices`: the same calls with Model prices (`modelprice:<open|set=<n>|row=<model>|input=<text>|output=<text>|cacheread=<text>|cachewrite=<text>|map=<model>|save|return|reset|escape|close>`):
  Set price opening the sheet on a model with no price, a rate refused, the price saved with Return, a second model
  mapped to it, the table marking both, then the price reset to Unpriced.
- `usage-sources`: Settings › Agent CLIs' Usage sources over a made-up quota endpoint (`{quota}`, which wants the fake `op`'s
  value as its token): a public address refused over plain http, a test without and with the token, one account skipped,
  the source saved, tested from its row, edited and removed
  (`usagesource:<add|name=<text>|url=<text>|token=<text>|test|save|cancel|drop|rowtest=<n>|edit=<n>|remove=<n>|confirm>`).
- `usage-limits`: the Usage page's Limits view over made-up subscriptions, with a linked machine (`studio`) and one nothing
  answers on (`attic`) (`limits:<show|history|refresh|allow=<question>|deny=<question>|type=<text>|pick|close>`): the questions
  for Codex here and on `studio`, one Claude login that is on both machines, the same email's team plan with an older
  reading, Codex's 30-day window and banked resets, then `/usage-limits` picked inside a message and its card, and the card of
  an agent that reports no limits.
- `usage-machines`: the Usage page over made-up calls here, on a linked machine (`studio`) and with one nothing answers on
  (`attic`): the total with `attic` named as missing, then `studio` alone and this computer alone
  (`usagemachine:<all|this|<name>>`), a price set on every machine with `attic` named as not changed, and a Rescan (`usagerescan`).
- `usage-approximate`: the same calls plus 48 stored without a cost whose transcript is gone, which the
  daemon's first scan estimates: the note counting them under the headline, with the unpriced warning.
- `usage-limit`: a thread whose scripted turn stopped on a usage limit resetting in 90 minutes
  (`{limitchat}`; `scripted-limit <minutes|unknown>` is such a turn): its card with Resume now,
  Resume at and Snooze until the reset, Resume at pressed (`usagelimit:<resumenow|resumeat|snooze|cancel>`)
  showing Resumes at with Cancel, the Threads row saying when it resumes, then Cancel; a thread
  with no reset time (`{unknownlimitchat}`) offering only Resume now and Snooze…, resumed now;
  Settings › Threads (`settingspage:threads`) with its switch turned on (`autoresume`), and a new
  limited turn getting its resume without a click.
- `threads-row-details`: the Threads list's Row details checklist (`rowdetails`), then Branch, Agent and
  model, Pull request and Activity turned on and Status off (`rowdetailitem:<n>`, the tenth is Reset to
  default), in a 1000 px window.
- `threads-drop-files`: a .md, a .rs and a PNG dropped on the first thread row (`dropfiles:1`): the
  thread opens with the three chips in its composer, unsent.
- `threads-pin-order`: three threads pinned (`pinrow:3` three times), the first dropped on the third
  (`placerow:1:3`, as a drag does) so it takes that place, then one unpinned (`unpinrow:2`) with the
  Unpinned toast and its Undo.
- `threads-bulk`: the Threads list with three rows picked (`pick:1,pickrange:3`), the bulk bar in the
  tab strip's place.
- `threads-snoozed`: a thread row's menu with the snooze presets open (`rowmenu:1,snoozemenu`),
  the thread snoozed until tomorrow in the opened Snoozed section with its undo, that thread open
  with its Wake bar, then its "Pick a time…" dialog.
- `threads-offline`: the daemon stopped (`daemon:stop`), two rows settled and one snoozed: marked
  "Will sync" in Settled and Snoozed, with a row's menu offering only those actions; then the daemon
  back (`daemon:start`) and the marks gone.
- `threads-range`: a row's quick button (Settle) dragged over five rows (`rangedrag:1-5`): marked
  with the count, dragged back (`rangeover:2`), out of the list (`rangeout`), cancelled with Esc
  (`rangeescape`), then released (`rangedrop`) with its one undo (`undo`). `{threads}` in a script
  starts four more threads first, so the list is long enough.
- `plan-designs-light`, `plan-designs-dark`: the seeded plan's Context with its own visual drawn in the sandboxed frame and a design picture, labelled apart from the project's items (`scrollcontext` brings the last one into view; `OT_APP_SCHEME` picks the scheme, set by the scenario's name suffix).
- `attach-visual`: a thread whose agent drew a visual (`{visualchat}` in a script starts it): its
  Attach to plan… button (`attachvisual`), the plan picker with the thread's project's plans first
  (`attachpick:<n>` picks one), the toast, the same visual attached again (already attached), and
  the plan's Context holding it once.
- `composer-steer`: a running turn of the scripted thread (`send:scripted-steer`), a message queued
  behind it, then sent into the turn (`steerqueued`, which steers the first queued message).
- `composer-goal`: `/goal` in a scripted thread: the `/` menu's entry, a goal of three turns
  running to met, one stopped at `--turns 2`, one paused and resumed from its strip
  (`goaltoggle`), stopped with Stop (`stopturn`) and one whose turn asks a question, then
  `/goal clear`. `scripted-goal <n>` is a goal that takes `n` turns.
- `plan-chat`: the seeded plan with its docked strip and compact composer, a message sent from it
  (`docksend`), and the Chat tab at full height (`plantab:chat`).
- `plan-tabs-narrow`: the seeded plan in a 520 px window: icon tabs with only the selected one
  labelled, on Tasks and on Chat.
- `tabs`: the tab strip over the seeded plan: one tab, a new tab (`newtab`) on a new thread, moved to Threads, the
  first thread opened behind it (`opentab:1`), back on the plan (`selecttab:1`), and the thread's
  tab closed (`closetab:3`).
- `tabs-select-maximize`: five tabs over the seeded plan: one shown beside it, maximized with
  ⌥⌘E (`maximizekey`) and back, promoted, then brought back maximized by ⌥⌘E with no split; then
  tabs picked with ⌘-click (`picktab:<n>`) and ⇧-click (`picktabrange:<n>`), the tab menu's Close
  Selected Tabs closing exactly those, and ⌘W (`closekey`) on a selection of every tab keeping the
  last one.
- `tabs-plan-tab`: two window tabs on the seeded plan, one on Tasks and one on Loop, each
  keeping its own sub-tab across switches.
- `tabs-move`: two tabs over the seeded plan, the second moved through Threads to Usage; its
  right-click menu, then Move Tab to New Window: the new window in front, holding that tab with
  its back (`inwindow:2` brings it forward for the shot).
- `tabs-narrow`: a 520 px window with three tabs: the header's tabs button and count, its list of
  the tabs, a cross that closes one with the list kept open, a row that switches and shuts it, and
  the window widened to 1000 px with the strip back.
- `open-in-window`: the Plans list's row menu with Open in New Window, a ⇧⌘-click on the plan
  that opens it in a second window (shot there, 600 × 480), the first window back in front still
  on Plans, ⌘K there marking the plan "Other window · switch", and ↵ leaving that window as it was.
- `windows`: two windows, 1100 × 760: the seeded plan in the first, a second opened with New
  Window (`newwindow`) and moved to Threads (`inwindow:2`), and a shot of each window, the second's
  first (`threads-window`, then `plan-window` after `inwindow:1`).
- `browser-pane`: the fixture thread's Browser pane: empty, a page served on this machine in it
  (drawn by the app's own webview, as a local page is), then beside the chat.
- `browser-native`: that local page drawn by the app's own webview: alone, beside the chat, and
  hidden while ⌘K is open over it.
- `browser-streamed`: the same page sent to the streamed profile (`browserstreamed`), as when its
  webview cannot be made.
- `browser-page`: a standalone Browser page from ⌘K's New browser tab: the palette row, the empty
  page in a window tab of its own, the local page opened in it, and the page again after another
  tab was selected.
- `triage`: Triage an issue from ⌘K: a thread in its own folder with the report, the playbook and a draft, and nothing run
  (the sandbox fetches the source from its fixture repository, not GitHub); the repositories as they were; the thread sent to
  the scripted agent; then the bug report sheet's Have an agent investigate (`feedbackinvestigate`), also at phone width.
- `default-browser`: Settings › Browser's Default browser row, run from the `dev-app` bundle so it
  has a bundle id, with Make OpenThrottle the default browser while another browser is, and Open
  links in under it, switched to the system browser (`openlinksin:system`) and back; then a
  link handed over as macOS does (`openedlink:<url>`) landing in a Browser page of its own.
- `thread-links`: thread links handed over as the system does (`openedlink:openthrottle://chat/<id>`):
  the thread opening in a new tab, the same link from another tab bringing that tab forward, an
  unknown id's "This thread is not here", and a `?machine=` link's "This thread is on studio" with
  Copy Link. `{linkchat}` gives the thread's id.
- `prompt-links`: prompt links handed over as the system does (as `open 'openthrottle://new?prompt=hi'`
  would): an `openthrottle://new?…` link with a repository, a driver, an unknown model and two
  zero-width characters opening an unsent draft in a new tab with its notice (2 hidden characters
  removed, the model ignored), then `openthrottle://chat/<id>?prompt=…` adding its prompt to that
  thread's draft with the Undo toast. Nothing is sent.
- `prompt-link-pr`: prompt links with `pr` on the fake forge: a new draft's chip naming pull
  request 15's head branch (the branch a send would start the thread's worktree on), then 11,
  from a fork, and 99, not found, each saying the draft starts on the default branch. Nothing is
  sent: the fixture's remote is never contacted.
- `opened-link-target`: from the `dev-app` bundle too: Settings › Browser's Links opened from
  other apps row, set to the focused thread's pane (`pagedefault:openedlinks:threadPane`); a link
  handed over landing in the fixture thread's Browser pane; and that tab's right-click menu
  (`browsertabmenu:1`) with Open in the other browser, Copy Address and Close Tab.
- `machine-stats`: the fixture thread's details column with most other rows hidden, so its Machine
  section (CPU, memory and pressure, load, disks with the data-folder and worktree ones marked) is in
  view, then again after the next readings.
- `thread-details-rows`: the fixture thread's details column with its "Show in details" menu
  (`detailsmenu`): Context and Started unticked (`detailsitem:<n>`, the fifteenth is Reset to
  default), the same rows hidden in a second window, every row hidden with the header and its
  menu left, then Reset to default.
- `browser-find`: find on page in that pane (⌘F), on the page sent to the streamed profile: matches
  in the page and in its same-origin frame, the next one marked in the frame, and a query with none.
- `browser-viewport`: viewport presets in that pane: the viewport menu,
  the local page as an iPhone SE in portrait and rotated, the same tab streamed (still rotated, laid
  out as a mobile page), then a freeform 720 × 480 with its drag handles.
- `browser-profiles`: Settings › Browser › Profiles with the one profile, then with Work and
  Testing added (`profileadd:<name>`), each with its folder and actions; then the fixture thread's
  composer with its profile beside the Browser switch, the profile menu (`profilemenu`) and Work
  picked (`profile:<name>`).
- `browser-import`: Import sign-ins on the Default profile (`importopen:<profile>`): the sites of
  a Firefox the sandbox seeds (`otd --cookie-import-home`), none ticked; searched
  (`importsearch:`) with two ticked (`importtick:<host>`); imported into the profile's browser
  (`importrun`) with how many were copied; then Safari, whose cookie file the sandbox makes
  unreadable, saying how to grant Full Disk Access (`importsource:<label>`).
- `dev-servers`: a dev server (`python3 -m http.server` on `0.0.0.0`) started in the fixture
  thread's terminal, listed under Running dev servers as `localhost`, then opened in its Browser
  pane with `devserver:1`.
- `remote-terminal`: the app as a paired client with Full access: a shell in the fixture thread with a
  command typed into the terminal's own field (`termtype:<text>`, as a phone's keyboard sends it) and its
  output, the panel resized, the shell closed (`termclose`), a shell opened with the Terminal button
  (`termtoggle`) and typed into at 390 × 844, a project action saved (`newaction:<name>=<command>`) and run
  (`runaction:<n>`); then the device lowered to Standard (`Sandbox::access_after`), with New terminal, Run
  and the action editor off and saying why.
- `terminal-phone`: a paired client in a 390 × 844 window, its terminal over everything under the page's header and with
  the key row of a touch screen (`termtouch` shows it; `termkey:<esc|tab|ctrl|left|up|down|right>` presses a key): Ctrl
  then c stopping a command, Up at the prompt and in vim, three tabs, the chat once it is hidden (`termtoggle`), and the
  bottom panel of a wide window with the same row, as on an iPad. A Mac has no on-screen keyboard and no touches: check those on a simulator.
- `terminal-long-press`: a finger on the terminal of a paired client in a 390 × 844 window: resting (`termhold`) opens the menu,
  whose items are `termmenu:<copy|chat|paste|text>`; Select Text's sheet over 5,000 lines (`termsheet:<copy|done>`), unmoved
  by later output; a slow drag (`termswipe:<pixels>`, down when positive) that only scrolls; the menu with a selection; and
  Paste off once an action has ended. `termsheet:copy`, `termmenu:copy` and `termmenu:paste` use the real clipboard, so the
  scenario leaves them out. iOS's own Paste bubble and selection handles need a simulator.
- `terminal-select-all`: a terminal that printed more than its 5,000 lines of scrollback, all of it selected with
  the select-all key (`termselectall`, ⌘A or Ctrl+Shift+A), still selected at its oldest line (`termscrolltop`, ⌘↑),
  then Add to chat pressed (`termaddchat`): a chip with the last 10,000 characters.
- `terminal-pages`: pages that commands open with `"$BROWSER"`: from the terminal of the thread on screen, in its
  Browser pane; from another thread's terminal, a toast whose Open (`toastbutton:<n>`, the nth button of the toasts)
  goes to that thread and page; then Settings › Terminal's Pages that commands open
  (`commandpages:<thread|computer>`). `terminal-pages-windows`: two windows, of which one reacts.
  `terminal-pages-remote`: the first in a paired client, then the toast at 390 × 844.
- `shared-actions`: the actions the fixture's `.openthrottle/project.json` shares: its page's block with the
  file's warnings, the drawer, Run asking first (`runaction:1`), the file changed before Approve and run
  (`sharedapprove`; `Sandbox::project_config_after` changes it), so the new text shows and nothing runs, then
  run; another approved from the palette, given a shortcut (`sharedshortcut:<name>=<chord>`) and run with it
  (`actionkey:<letter>`, ⌥⌘ and that letter); one hidden (`sharedhide:<n>`); and an own action saved with every
  option on (`newactionoptions:<name>=<command>`), its form opened (`editaction:<n>`).
- `action-preview`: a shared action with `openPreview` whose server takes a few seconds: Open on its drawer row and
  terminal while it waits, its page opened in the thread's Browser pane once it answers, run again on the same tab,
  then one whose server never answers. `action-preview-remote`: an own one (`newpreviewaction:<name>=<url> <command>`)
  run from a paired client, its page through the preview tunnel.
- `default-thread-mode`: the fixture's `.openthrottle/project.json` starts new threads in a new worktree: its page
  listing the file's settings, a new thread (`newthreadin`) with the worktree chosen, one click back to the checkout
  (`usecheckout`) that another thread in between does not undo, then Settings › Worktrees (`worktreescope:<n>`) naming
  the file, overriding it and going back to it (`defaultthreadmode:<checkout|worktree|reset>`).
- `project-icon`: the fixture's `.openthrottle/project.json` names an `icon`: the picture in the Projects list and the
  project's editor (`openproject:<name prefix>`, `editproject`), the file changed (`Sandbox::icon_after`), an uploaded
  picture (`projectpicture:<png file>`, `saveproject`) replacing it, removed (`projectpicture:remove`) so the icon shows
  again, then the file made an SVG: the warning on the repository's page and the abbreviation badge back.
- `settle-script`: a scripted thread in a new worktree, settled from the Threads list, whose repository's own
  `runOnSettle` action fails: the notice naming both, then the thread opened with the action's kept terminal.
- `dev-server-stop`: one terminal printing two local URLs, both listed with Open and Stop
  (`devservers:2` waits for them), the second's Stop pressed (`devserverstop:2`) and shown off
  while the stop is on its way, then both rows gone with the terminal (`devservers:0`).
- `agent-preview`: a thread whose agent (the scripted driver, with the browser on) opened two
  tabs through `ot-mcp --browser`: the live preview floating over the chat, above a grown composer,
  moved to a corner, on the other tab, collapsed, then docked in the Browser pane. `{agentchat}` in
  a script starts that thread and stands for its id.
- `agent-control`: the same thread: Take control on the floating preview (`agentpreview:take`),
  the held page docked in the Browser pane, then Hand back (`agentpreview:handback`).
- `race-panel`: the seeded plan's Output tab with its race: candidates, scores, the winner and the
  per-driver win rate and cost.
- `browser-picker`: the element picker in the fixture thread's Browser pane beside the chat: on
  over the app's own webview (`browserpick`), then on the page sent to the streamed profile, an
  element hovered with its overlay (`pickhover:120x250`) and picked into the composer as a page
  element chip (`pickclick:120x250`).
- `composer-image-as-file`: a picture attached in a thread whose agent takes none (the scripted
  driver): the composer's note that it goes as a file, then the sent turn.
- `attachment-preview`: a file of each type attached in a scripted thread, each previewed from its
  composer chip (`preview:<name>`) with Markdown's source (`previewsource`) and Escape closing it
  (`previewescape`), then each again from the sent turn.
- `question-files`: a scripted thread's question card (`{questionchat}` starts it) with a note and a
  picture attached to the answer (`answerfiles`), answered with a number key, the answered card
  opened (`openresolved`), then the same card after leaving the thread and reopening it.
- `text-attachments`: the fixture thread's composer with a `.md`, a `.rs` and a PNG attached
  (`attachfiles`), then the sent turn with the same chips.
- `composer-agent-commands`: a scripted turn (`send:scripted-commands`) reports the agent's own
  commands, then the `/` menu lists them under the agent's name, one is picked, and a new thread
  has the same list.
- `agent-models`: Settings › Models › Agent models: a built-in renamed, models added and a flag-like
  id refused; the added ones picked in the model picker, a thread (sent), a plan's run settings and a
  new automation; then one removed with its thread still on its id, and the rename reset.
- `composer-suggest`: Settings › Composer's Suggest the next message, off and then on
  (`suggestions`), a scripted turn and the grey suggestion in the empty composer, Tab putting it in
  the draft (`tabkey`) and Esc dropping the next one (`esckey`). Background text is set to the
  scripted driver, so no model is called.
- `composer-recall`: Up in a scripted thread's empty composer (`arrowkey:<up|down>`) recalls the
  sent prompts and Down comes back to empty; then a new thread recalls across threads.
- `composer-stash`: the fixture thread's draft with attachments stashed with ⌘S (`stashkey`), the
  list of stashes, one restored over a new draft (`stashpick:<n>`) and one deleted
  (`stashdelete:<n>`).
- `composer-drafts`: text typed in the fixture thread with a `.md`, a `.rs` and a PNG attached,
  then the same thread in a second window, whose composer reads the draft back from `otd`.
- `composer-long-messages`: a 300-line paste (`pastetext:<lines>`) becoming
  `pasted-text-1.txt` in the fixture thread's composer, its Undo (`undopaste`), then a draft near
  and over the 120,000-character limit (`filldraft:<characters>`). Nothing is sent.
- `composer-markup`: Mark up on a large image (`attachlarge`) from its preview (`markup:start`):
  marks drawn with the picture fitted to the window (`markup:<rectangle|arrow|pen|text>`,
  `markup:<color>`, `markupdrag:<x>x<y>-<x>x<y>` in percent of the picture, `markuptext:<text>`),
  `markup:undo`, `redo`, `clear`, `actual`, `done`, reopened, `revert`ed and sent.
- `page-chips`: the fixture thread's composer with a page element chip and a page region chip
  (`pagechip:element`, `pagechip:region`), each with its crop.
- `window-chip`: a scripted thread's composer with a captured window whose app text was cut
  (`windowchip:<text|cut|plain>`) and one with no title or text: the app text opened (`windowtext`), then
  the draft stashed, brought back and sent.
- `snap-shot`: Take SnapShot (`takesnapshot`, after `snapshots:on`) with a made-up window (`OT_APP_SNAP_SHOTS=sample`):
  two from the Plans list, both in one new thread, one in the thread on screen, one with the daemon stopped, whose
  failed upload is retried once it is back (`windowretry`), then the command in ⌘K.
- `snap-shot-settings`: Settings › SnapShots with a made-up engine that allows nothing yet (`OT_APP_SNAP_SHOTS=asking`):
  off, turned on with Screen Recording missing (`snapshot:<enabled|text|sound|flash|animation|ask|reset-ask|record|reset|test>`
  presses that control), ready after Reset and ask and Accessibility's Ask for access, then the recorder with chords
  pressed in it (`snapshotkeys:<chord>`): one refused, one another app holds, one that works and Esc, the app text and
  feedback switches, and Test capture.
- `context-chips`: a scripted thread with a terminal open: output selected by dragging
  (`termdrag:<x>x<y>-<x>x<y>`, percent of the shown terminal) and added with Add to chat
  (`termadd`), a review comment on the first added line of the thread's diff (`askline:<comment>`)
  and a page element chip, each chip above the composer and its token in the draft; then the draft
  stashed and brought back.
- `browser-annotate`: region annotations in the fixture thread's Browser pane, on the page sent
  to the streamed profile: on (`browserannotate`), a region dragged out with its note popover
  (`annotatedrag:16x16-300x80`, `annotatenote:`), a second added (`annotateadd`), then both as
  page region chips in the composer.
- `browser-record`: a screen recording of that page, beside the chat: the Record button ready,
  the recording row counting (`browserrecord:start`), then stopped and saved
  (`browserrecord:stop`, `browserrecord:saved`) with the GIF's path in the composer as an `@`
  mention.
- `source-switch`: Settings › Paired devices as a paired client: the Which computer section with Use another computer (`OT_SOURCE` is set in the sandbox, so the buttons are disabled: the environment wins).
- `connection-test`: Settings › Paired devices as a paired client: Test connection (`testconnection`)
  pressed, with its verdict and each address's stages and durations.
- `port-forward`: Settings › Paired devices as a paired client: the Ports list, a host port forwarded to
  this device (`forwardport:<port>`) with its local URL, Copy and Stop, then stopped
  (`forwardstop:<n>`).
- `device-approval`: Settings › Paired devices as a paired client while a device asks to be let in by a
  code (`{accessrequest}` in a script starts `ot pair --request` against the sandbox daemon): its
  "wants access" card with the code and certificate, then Approve (`approverequest:<n>`) and the
  device listed.
- `environment-names`: Settings › Paired devices as a paired client: This computer's Name (the host's until
  renamed), renamed (`renameenvironment:<name>`) and pinned as a favorite (`favoriteenvironment`).
- `environments`: the sidebar over two environments: a second `otd` (own data, a thread asking for
  approval) whose token the app holds in `environments.json`: both daemons' threads in one list with the
  second labelled, filtered to it (`environmentpick:<n>`), starred first (`environmentstar:<n>`), then the
  second stopped (`daemon:stop` stops it, not the app's own) and its thread greyed out.
- `host-picker`: the same two environments holding one repository: its Hosts card with the second's
  weight lowered (`openrepo`, `hostweight:<up|down>:<n>`), a new thread's host picker (`newthreadin`),
  the second environment picked (`pickhost:<n>`, 1 is Auto) and a message sent: the thread runs there
  and is listed under its name.
- `phone-access`: Settings › Paired devices on the Mac itself, phone access turned on (`phoneaccess`): the
  Tailscale row and the addresses a pairing code carries, each with its kind.
- `relay-setting`: Settings › Paired devices on the Mac itself, with "Reach this Mac from anywhere" above phone access: off
  by default with its relay address field, then turned on (`relay`) with no address saved, which says to
  set one first.
- `browser-tunnel`: the app as a paired client of the sandbox daemon, as a phone is (it pairs with
  `ot pair` and reaches otd over TCP+TLS only): a local page in the fixture thread's Browser pane,
  drawn by the app's own webview through otd's preview tunnel, alone and beside the chat.
- `sidebar-resize`: the nav sidebar at its default width, set to 320 (`sidebarwidth:<points>` or
  `default`), hidden (`sidebar:hide`, `sidebar:show`) and brought back by its edge handle
  (`sidebarrestore`) at the same width, then a 520 px window with no handles.
- `composer-cite`: part of a scripted reply selected (`selectreply:<n>`) with its Cite button
  (`cite`), a comment typed on the quote chip that took the keyboard (`citecomment:<text>`), a second
  quote from another reply, a selection across replies (`selectacross:<n>`), the selection's context
  menu (`replymenu:<n>`), a chip clicked to scroll to its reply (`quotechip:<n>`), and the sent message
  (`sendtap`).
- `composer-fork-skills`: `/fork` disabled in the `/` menu on the scripted agent (it cannot fork),
  `10:30 https://` opening no menu, `:` offering the fixture's skill, its body inserted and taken
  out by the field's undo (`fieldundo`), then a `scripted-b` thread where `/fork try it with X`
  opens the fork with that draft.
- `composer-mentions`: the composer's `@` menu: a bare `@` (with an unreachable linked machine
  said under it), a thread found by title and picked as a chip (`mentionrow:<n>`), a folder
  (`mentionfolder:<path>`), a model picked, and the sent message.
- `pull-request-ci`: CI jobs on a pull request's Checks tab, the fake forge standing in for GitLab's pipeline: the jobs by stage with status and duration, the failed job's log opened (`prdcilog:901`, only its tail is read) and closed, the running job's log (`prdcilog:903`, read again every few seconds), then Retry on the failed job (`prdciretry:901`) and the refreshed list showing the new job running.
- `pull-request-revert`: the fake forge's fork pull request #11 on the Checks tab with Approve and
  run (`prdapproveruns`) starting its waiting workflow runs; then #15 merged from its page
  (`prdmergesubmit`) and Revert (`prdrevert`), which opens the new pull request's page.
- `pull-request-offline`: the Pull requests list and a pull request's page in a 390 × 844 window, as
  on a phone: the list as cards, the page, its Files tab and a written review guide; then the daemon
  stopped (`daemon:stop`): the list and the opened pull request with its guide stay readable and say
  when they were fetched; a comment (`prdnote:<text>`) and a review
  (`prdsendreview:<approve|changes|comment>:<text>`) written offline show as waiting, and are sent
  when the daemon is back (`daemon:start`).
- `pull-request-guide`: a pull request's Files tab on the fake forge, its review guide written by
  the scripted driver as background text (`prdguide`): the summary and ordered stops, Follow guide
  (`prdguidefollow`) bringing the first hunk into view with its Look closely flag, Next
  (`prdguidenext`), the daemon restarted and the guide read back, then a push (`prdpush`) marking it
  stale with Regenerate.
- `opened-link-pr`: a pull request link of the fixture's repository handed over as macOS does (`openedlink`) on
  the fake forge: it opens the pull request's page, not a browser tab.
- `opened-link-prompt`: a prompt link (`openthrottle://new?prompt=…`) handed over as macOS does (`openedlink`): a new draft holding the sample text, nothing sent.
- `pull-requests`: the Pull requests page on the fake forge, over the fixture and four more
  repositories: loading, three repositories failing in one notice (`prdetails` opens or folds its
  details, `prdismiss`), Load more (`prmore`), a refresh no forge answers (`prrefresh`) with the
  older list labelled, and `prretry`; then every repository's pull requests in one list with review and checks, narrowed
  (`prmenu:<state|author|reviewer|repository|checks|sort>:<n>` picks the nth option), saved
  as a view (`prsave`, `prname:<text>`), a second view, the chosen view's menu
  (`prviewmenu:<n>`: Rename, Move earlier, Delete), a tab (`prtab:<n>`, 1 is the default view) and
  `prquery:<text>`; then the daemon restarted and the views read back with their filters.
  The fake forge reads how its pages behave from the sandbox's `pull-requests.json` at each ask
  (`OT_FAKE_PULL_REQUESTS` names it): `delayMs`, `extra` (older pull requests per repository),
  `extraAuthor` (who opened those), `failures` (a reason by `owner/name`) and `outage`; a scenario changes it after a named shot
  (`Sandbox::forge_after`).
- `pull-request-filters`: that page's filters on one line in a 980 x 700 window, with a long author and
  repository chosen, at normal text size and two sizes up (`textlarger` presses ⌘+ once; the size is
  kept in the sandbox): the buttons and menus used as a hand does (`prfilter:<menu>`, or `more`, opens
  one, `prfilterkey:<down|up|press|escape>` works its focused item), a filter inside More filters
  opened, changed and cleared by keyboard, then in a 520 px and a phone-sized window.
- `pull-request-loading`: a pull request's page while the fake forge takes seconds to answer (`delayMs` holds back a
  pull request read on its own too): placeholders on each tab and in narrow windows, the page loaded, a refresh keeping it, a
  first load failing (`outage`) with Try again (`prdtryagain`), then one with no description, reviewers or labels (`"bare": true`).
- `pull-request-missing`: a pull request whose diff the fake forge refuses as too large: its other tabs as always, the
  Files tab with the files, the reason and Try again (`prdtryagain`), refused again and then answered; then one whose
  checks, approvals, threads, comments and commits are not known, with a caution over Merge. `missing` in
  `pull-requests.json` holds what the forge's CLI prints, by part: `diff`, `files`, `reviewThreads`, `comments`,
  `approvals`, `checks`, `commits` or `mergeMethods`.
- `pull-request-large`: a pull request of 485 files: the details before any file, the first 100 with the
  "100 of 485 files" row, Load more files (`prdmorefiles` presses it, and Try again in its place) failing, then loading
  without moving the rows in view, a viewed mark and a draft comment kept, every page loaded, a file the forge gives no
  patch of, narrow windows, and a push starting again from the first page. In `pull-requests.json`, `files` is how many
  files pull request #15 changes, `filesDelayMs` how much longer each page of them takes and `filesFailPage` the page
  that fails, counting from 1.
- `pull-request-wide`: a pull request with long branch, reviewer and label names, a wide table and a wide code
  block, and all three merge methods (`"wide": true` in `pull-requests.json`), in windows from 980 to 390 px and
  with larger text. `fitswide:<selector>` fails when something in that part of the page sticks out of it sideways or
  is cut off, and names it; what scrolls in a box of its own is fine. `prdmergekey:<left|right>` presses an arrow on
  the chosen merge method.
- `wake-on-pr`: a thread with an open pull request (`{prchat}`) and its details column's Wake on PR
  activity switch: on, switched off (`wakeonpr`), on again, then disabled with the daemon stopped.
- `composer-pull-requests`: the composer's `#` menu on the fake forge: a pull request found by
  number and by title, its chip, a pasted URL (`pastepull:<n>`) making the same chip, the sent
  message and a heading. Run it with `OT_FAKE_ISSUES_UNREACHABLE=1` for the signed-out row.
- `composer-edit-from-here`: Edit from here on the third of five messages: its dialog with and
  without Also restore files (`editfrom:<n>`, `restorefiles`), confirmed (`editconfirm`) so two
  turns are left and the message and its files are back in the composer, Undo (`editundo`), then
  the edit again and the message sent.
- `subagents-beside`: a thread whose (scripted) agent started two subagents: a card clicked
  (`subagentcard:<n>`) showing the subagent's read-only thread beside the parent, the parent
  focused with Promote and Close on the beside pane, Promote (`panepromote`) showing it alone and
  its Back (`paneback`), the other card's pane closed (`paneclose`) leaving the parent alone, then
  a ⌘-click (`subagentcardtab:<n>`) opening a new tab instead.
- `real-subagents`: a real agent, not the scripted driver, asked to start two subagents. Set
  `OT_VERIFY_DRIVER` (for example `codex`, `opencode`, `grok`, `antigravity`) and
  `OT_VERIFY_PROMPT`. The thread starts through `ot thread start --access full-access` in the
  fixture repo once the app takes its `start` shot, using your own sign-in for that agent, and the
  script opens it by title (`{realtitle}`: the prompt's first words, up to the first `,` `:` or
  `(`). Shots are taken while the turn runs, then from the second subagent's thread while it runs
  (`opensubagentnth:<n>` opens the nth subagent card from the view model, not by a click), then of
  each child once done. A `--script` of your own must keep `shot:start` and `chat:{realtitle}`.
  The agent's footer shows its account email: black it out before a shot leaves the Mac.
- `side-chat`: `/side` and `/btw` on a scripted thread (its agent cannot fork, so the fork goes
  through the handoff) while a `scripted-steer` turn runs with a message queued: the `/` menu's
  `/side` and `/btw`, `/side what does this function return?` opening the fork beside its parent
  with that question as its first message and "Side chat of <parent>" above it, the parent's pane
  brought back by that link (`sidechatparent`) with its turn and queue as they were, then `/btw`
  alone opening an empty fork beside with its composer focused.
- `add-to-chat`: Add to chat on a side chat (`/side scripted-reply formatter`) beside its parent:
  the side chat's reply with Add to chat under it (`addtochat:<n>`, counting only the replies
  that offer it, not the turn the fork carried over), its quote chip and link chip at the end of
  the parent's draft with the parent's pane focused, the side chat's pane focused again
  (`focuspane`) and part of its reply selected (`selectreply:2`) and added on its own, the sent
  message, then the parent archived from the Threads list and Add to chat disabled in the side
  chat's More actions menu (`moremenu`) and under its reply.
- `automations`: the Automations list, an automation's page and its editor (`tab:automations`, `sched`, `schedit`), ⌘K
  finding Automations by its old name (`palettetype:schedule`) and opening it, then Settings › Automations opened by the
  page's old id (`settingspage:scheduled-runs`).
- `automation-when-busy`: the automation editor (`newautomation:new`): no "When the chat is busy" row for a
  new thread each run, then Continue one thread (`scheddest:chat`) shows it at Queue, and Steer
  picked (`schedbusy:steer`). Continue one thread also shows the "Compact between runs" switch, on.
- `automation-command`: the editor's Run a command ([command-automations.md](command-automations.md); `schedaction:<prompt|command>`, `schedcommand:<line>`): its folder,
  timeout, When already running (`schedoverlap:<skip|queue|parallel>`), where Run several at once is off on an
  existing checkout and says why, then on in a new worktree (`schedwhere:<worktree|checkout id>`), If interrupted and
  Agents it starts may use; then the prompt again, as it was typed, and the command on a webhook.
- `automation-items`: the editor's two triggers on new issues and pull requests (`schedkind:<webhook|issue|pullrequest|time>`):
  the prefilled prompt, which the other trigger replaces until a placeholder is typed into it (`schedinsert:<n>`), the
  account, names and labels (`scheditems:<me|named|anyone|checkout|forks|again>`, `scheditems:<author|label|tag>=<name>`,
  `scheditems:removelabel=<name>`), the warnings of Anyone and Also from forks, the tags, then saved, its page, and the
  editor of its copy (`schedduplicate`).
- `automation-items-signed-out`: the same editor after the sandbox's daemon came back signed out of the forge: what to do and Check again.
- `automation-items-phone`: such an automation (`{pullautomation}` makes it) in a paired client at 390 × 844: its settings on
  its page and in its read-only editor, and a new automation without these triggers.
- `automation-item-runs`: three automations on issues and pull requests (`{itemruns}` makes them, and three issues): the line
  for items that wait on the hourly limit, Run now asking which pull request and which issue (`autoruns:pick=<n>`) and the
  runs it makes, the runs of every automation by subject, by tag and unfiltered (`autoruns:<subject|tag>=<n>`,
  `autoruns:all`), the issue and the pull request listed there with their runs (`autoruns:open`) and the same numbers of
  another repository (`issueopen:<n>`, `propen:<n>`) without any, then the failing check on the
  open page and in the list, after the sandbox's daemon came back signed out of the forge.
- `issue-people`: the Issues page's Assignees filter (`issuefilter:1`) on a fake forge that refuses to list its people
  (`peopleOutage`, `peopleDelayMs` and `people` in the fake forge's file): the reason with Try again
  (`issuepicker:<n|retry|refresh|close>`, `n` being a picker of an open issue's properties), the people once it answers, the same ones at once while it is down, a
  failed Refresh, an issue's own Assignees picker, and the filter after the daemon came back.
- `automation-item-runs-phone`: the same in a paired client at 390 × 844, without the failing check.
- `automation-limit`: two automations due together (`{limitruns}` makes them, and sets the overall limit to 1 with
  `ot settings`): why the second waits, in the list and on its page, then Settings › Automations' Run at most N
  automations at once: a count refused, one saved (`automationlimit:<text>`), and the switch (`automationlimit:<on|off>`).
- `automation-limit-phone`: why it waits, in a paired client at 390 × 844.
- `automation-saved-state`: an automation with three saved keys (`{savedstate}` makes it), whose script uses `ot state`: its Saved state tab
  (`schedtab:state`), a value holding HTML shown as text (`schedstate:open=<n>`), a value and the list changing while a run
  writes, one key deleted (`schedstate:delete=<n>`), then Clear all (`schedstate:<clear|confirm|cancel>`) and the tab gone.
- `automation-saved-state-phone`: the same in a paired client at 390 × 844, which only views it.
- `automation-command-approval`: a command automation an agent made (`{agentautomation}` makes it through `ot-mcp`): its page
  with the whole command, the folder, the trigger and what approving does not cover, its Command tab
  (`schedtab:prompt`), then approved (`schedapprove:now`).
- `automation-command-phone`: the same automation in a paired client at 390 × 844: read-only, saying where it is edited,
  and a new automation that offers only a prompt.
- `automation-run`: one command run (`{commandrun}` writes `nightly.sh` in the fixture and has an automation run it, made with
  `ot verify-command`), run by hand (`cmdrun:now`) and opened (`cmdrun:open`): the log at two moments
  while it grows, a step's output (`cmdrun:step=<name>`), its question in the run and in Needs you,
  answered with a real number key (`numberkey:<k>`) and gone, the failed run with Resume and Start over,
  the resume that a changed step stops (only Start over, naming the step), and a new run cancelled.
- `automation-refused`: an automation (`{refusedrun}` writes its runs into the sandbox's database) whose newest run was
  refused four commands nobody allowed in time: the warning naming three and counting the rest, and an older run
  that timed out waiting for permission.
- `automation-run-phone`: the same run in a paired client at 390 × 844: its page, its question there and in
  the Needs you sheet (`cmdrun:sheet`), answered with a note, then the failed run.
- `automation-webhook`: the automation editor's On webhook kind (`schedkind:webhook`) with a name and a prompt
  template (`schedname:`, `schedprompt:`), the GitHub preset (`schedwebhook:github`;
  `condition`, `rotate-token`, `rotate-secret`, `confirm`, `cancel` and `done` are the other
  actions), saved (`schedsave:now`): the URL and secret reveal; Done opening the detail, whose Deliveries tab
  (`schedtab:deliveries`) is empty because the sandbox's relay address answers nothing; then Settings ›
  Automations with its Webhooks relay section.
- `webhook-deliveries`: a webhook automation seeded with `ot verify-seed --webhook` (fired once, so it
  has a run) and six deliveries written straight into the sandbox's database, since there is no
  relay: one accepted and linked to the run, and refusals for a bad signature, the filter, a
  duplicate, the rate cap and size. The Deliveries tab (`schedtab:deliveries`) with each picked
  (`delivery:<n>`), the detail's redacted headers, payload and prompt, the run's thread
  (`delivery:run`), then the editor (`schedit`) with its two filter rows and the Rotate URL and
  Rotate secret confirmations (`schedwebhook:rotate-token`, `rotate-secret`, `cancel`). The
  headers are seeded already redacted: this does not exercise the redaction itself.
- `review-round-trip`: comments on a diff line, sends it, waits for the scripted fix turn (a driver that
  appends one line and commits, no agent CLI), and approves, with a shot at each stage.

Screenshots are written as `<n>-<name>.png`, at the default window size unless the scenario
sets one.

## Add a scenario

A change that only adds a scenario keeps `cargo xtask ci --base` scoped: `verify_app.rs` is on `XTASK_EXEMPT` in `xtask/src/ci.rs`, so the gate lints and tests `xtask` alone.

Add a `Scenario` to `SCENARIOS` in `xtask/src/verify_app.rs`: a name, a one-line `about`, whether it opens
the seeded task on its Changes tab (`open_task`) or the seeded plan (`open_plan`), a window size or
`None` (`window`), whether the app is a paired client over TCP+TLS instead of a local one
(`remote`), whether it runs from the `dev-app` bundle instead of the bare binary, for what needs a
bundle id (`bundled`), and a comma-separated `OT_APP_SCRIPT`. The steps are
parsed by `ot_app_core::script`; besides the existing ones there are `comment:<file>:<line>:<text>` (no
commas in the text), `sendreview`, `modelagent:<driver>`, `modeladd:<id>=<name>`, `modelrename:<id>=<name>` and `modelreset:<id>` (Settings › Models › Agent models), `choosemodel:<id>`, `planagent:<driver>`, `planmodel:<id>`, `newautomation:new`, `schedagent:<driver>` and `schedmodel:<id>` (pick in the composer, the plan's run settings and the automation editor), `reviewwait:<awaiting|requested|addressed>`, `approve`,
`activityline:<n>` and `stepdiff:<n>` (open or close the nth activity line; press the nth Open diff button), `modelpicker`, `activitystep:<n>` (open or close the nth step row of an open activity line), `linkmenu:<n>`, `linkmenukey:<n>`, `selectmenu:<n>` and `selectmenukey:<n>` (the text menu on the nth transcript link or sent message), `selectpage` (select the transcript or the page's main column), `pick:<n>` and `pickrange:<n>` (tick the threads list's nth row; a range is a shift-click), `dropfiles:<n>` (sample files dropped on the nth row), `pinrow:<n>`, `unpinrow:<n>` and `placerow:<n>:<m>` (pin or unpin the nth row; drop the nth on the mth), `grouping:<yourGroups|status|project>` and `projecttoggle:<n>` (the list's grouping; collapse the nth project), `newgroup:<name>`, `rowgroup:<n>:<g>`, `pingroup:<g>`, `groupmenu:<g>`, `groupmenuitem:<n>` and `grouparchiveconfirm` (thread groups: make one, put the nth row in the gth, pin it, open its menu, pick its item, answer Archive all),
`snoozemenu`, `snoozepick:<n>` and `snoozedsection` (open the snooze presets of the row whose menu is open, pick the nth one shown, and open or close the Snoozed section), `settledsection` (the same for Settled), `daemon:stop` and `daemon:start` (take the sandbox's daemon away and bring it back on the same data, once each in a script; `connwait:<offline|online>` waits until the app has seen it),
`rangedrag:<from>-<to>`, `rangeover:<n>`, `rangeout`, `rangedrop` and `rangeescape` (press a
thread row's quick button and drag to another row, on to a row or out of the list, release, Esc),
`undo` (the Threads list's Undo),
`tabletext:<n>` and `tableimage:<n>` (press Copy as text or Copy as image on the nth table on
screen),
`steerqueued` (send the first queued message into the running turn),
`attachpreviews`, `preview:<file name>`, `previewsource`, `previewclose` and `previewescape` (sample files of each previewable type attached, one previewed from its chip or sent turn, Markdown's source, close and Escape),
`attachvisual` and `attachpick:<n>` (Attach to plan… on the open thread's first visual, and the nth plan of its picker), `plantab:<label>` (a plan tab by its label, such as `chat`), `attachfiles` (a sample .md, .rs and PNG attached to the open thread's composer), `pagechip:<element|region>` (a sample page chip in the open thread's composer), `pastepull:<n>` (paste the fake forge's URL of pull request n), `browserpick`
(the Browser pane's element picker on or off, as ⇧⌘C), `pickhover:<x>x<y>` and
`pickclick:<x>x<y>` (point at or click the streamed page there while the picker is on), `browserannotate` (the pane's region annotations on, or off as Done does), `annotatedrag:<x>x<y>-<x>x<y>`, `annotatenote:<text>` and `annotateadd` (drag a region out over the streamed page, type its note, no commas, and Add it), `chatdrawer` (open or close the thread's details column), `sidechatparent` (the parent's title in a fork's "Side chat of" line), `addtochat:<n>` (Add to chat under the nth reply that offers it), `moremenu` (the focused toolbar's More actions menu), `devserver:<n>` and `devserverstop:<n>` (Open or Stop on the nth row
of the thread's Running dev servers; `devservers:<n>` waits until exactly n are listed), `termdrag:<x>x<y>-<x>x<y>`, `termadd` and `askline:<text>` (select in the
shown terminal, Add to chat, and ask about an added line of the thread's diff), `docksend:<text>` (send from the plan
chat dock), `subagentcard:<n>` and `subagentcardtab:<n>` (click or ⌘-click the nth subagent or delegated chat's card in the open thread), `opensubagentnth:<n>` (open the nth subagent card's thread from the view model), `panepromote`, `paneclose` and `paneback` (the beside pane's Promote and Close, and the focused pane's Back), `threadfiltertype:<text>` (type into the Threads list's text filter), `tabsbutton`, `tabsrow:<n>` and `tabsclose:<n>` (a narrow window's tabs button, and its
list's nth row and cross), `newtab` (a tab on a new thread, as ⌘T), `selecttab:<n>` and
`closetab:<n>` (the window's nth tab), `tabmenu:<n>` (right-click the strip's nth tab: Move Tab
to New Window, Close Tab), `picktab:<n>` and `picktabrange:<n>` (⌘-click and ⇧-click the strip's nth tab: the tab selection), `closekey` and `maximizekey` (⌘W and ⌥⌘E on the page), `opentab:<n>` (the nth row of the Plans or Threads list on
screen, in a background tab), `window:<w>x<h>` (resize the window the script runs in, in points), `newwindow` (open another
window, as New Window does; the script goes on in the one it was in), `inwindow:<n>` (once the nth
window is open, counted in the order they opened from 1, bring it to the front and run the rest of
the script there: its view, intents, page steps and `window:` size),
`planwindow:<n>` and `rowwindow:<n>` (⇧⌘-click the nth plan or thread row: open it in a new
window), `planmenu:<n>` (right-click the nth plan row), `palettekey:shiftcmdenter` (⇧⌘↵ in ⌘K),
`agentpreview:<collapse|close|pane|float|corner:<corner>|select:<n>|take|handback>` (the open
thread's agent tab preview), `pagedefault:<row>:<id>` (a Settings › Browser › Pages option, `openedlinks` and `agenttabs`
among the rows), `profileadd:<name>` (add a Settings › Browser profile), `profilemenu` and
`profile:<name>` (the open thread's browser profile menu, and a profile picked in it), `browseropen:<url>` (a new tab of the open thread's Browser pane, or of the Browser page on screen), `browserpage` and `browserpage:<url>` (a new standalone Browser page in a window tab of its own, as ⌘K's New browser tab, empty or on that address), `openedlink:<url>` (a link handed to the app as macOS does once it is the default browser), `browsertabmenu:<n>` (right-click the nth tab of the Browser pane or page on screen), `browserstreamed` (its selected
local tab to the streamed profile), `browserfind`, `findtype:<text>`,
`findnext` and `findprev` (the pane's find bar, as ⌘F, typing, ↵ and ⇧↵ do), `viewportmenu`,
`viewport:<fill|freeform|preset id>`, `viewportrotate` and `viewportsize:<w>x<h>` (the pane's
viewport menu, a choice in it, Rotate, and a freeform drag to that size), `browserannotate`,
`annotatedrag:<x>x<y>-<x>x<y>`, `annotatenote:<text>` and `annotateadd` (the pane's region
annotations on or off, a region dragged out over the streamed page, its note and Add),
`browserrecord:<start|stop|saved>` (the pane's Record, its Stop, and waiting until the recording
is saved), `enterkey` and `cmdenter` (Return and ⌘↵ in the composer), `steerkey` and `editkey` (⇧⌘S and ⇧⌘E on the queued messages), `followups:<queue|steer>` (that Settings › Composer choice, on the Settings tab) and `shot:<name>`. A capture takes the app's front window, so with several windows put the script in
the one to capture with `inwindow:<n>` first: a window that was never brought forward can capture
as a blank page. Try steps without a new scenario with `--script "<steps>"`. A new step belongs in
`crates/app-core/src/script.rs`, with a test.

- `machines`: Settings › Machines as a paired client: empty, a machine linked by its pairing code
  (`linkmachine:<name>=<code>`; the sandbox daemon links itself), renamed (`renamemachine:<old>=<new>`),
  then removed (`unlinkmachine:<name>`). The sandbox daemon's machines folder is its own.

- `ssh-hosts`: Settings › Machines › Add SSH host, then Test connection (`testssh:<host>`) on a host that
  refuses the connection: the Sign-in step is marked failed with ssh's reason.

- `continue-on`: an idle thread's More menu with Continue on another machine…, its picker over the
  one linked machine (a second `otd` the sandbox daemon is linked to: `{environment}{linkstudio}`),
  the move (`continueon`, `continuepick:<n>`), the new thread opened, then the old thread with its
  "Continued on" banner (`continued`). `{continuechat}` starts the thread that moves.
