# Devices: iOS Simulators and Android

A thread can show, drive and share the iOS Simulators, Android emulators and Android phones of otd's machine, and of
other machines over SSH (plan `01a2a1bd`). This page says what there is, what it needs, where it stops, how the code does
it, and which capture and input paths were chosen, measured and rejected.

## What there is

| Part | What it does | More |
| --- | --- | --- |
| Settings › Devices | What each kind of device needs, how to connect a phone, Agents can use devices, other machines, Check versions | [Through otd](#through-otd) |
| Devices pane | In a thread's right panel, alone or beside the chat: a tab per device, its live screen, click, drag, scroll and type | [Through otd](#through-otd) |
| Toolbar | Home, Back, Recents, rotate, fold and unfold, 3D view, Tools, Float over chat, Power off | [The toolbar](#the-toolbar) |
| Tools drawer | The app in front and its accessibility tree, dark mode, text size, accessibility, location, permissions, push, orientation, network | [Settings, permissions and the app in front](#settings-permissions-and-the-app-in-front) |
| Floating device | A device over the chat; in a narrow window, a button above the composer | [Through otd](#through-otd) |
| Agents | `ot-mcp --devices` and `ot device`, behind two switches | [Agents](#agents) |
| Remote viewers | A paired iPhone or a remote ot-app | [From a phone or another computer](#from-a-phone-or-another-computer) |
| Other machines | A Mac or a Linux machine over SSH | [Another machine over SSH](#another-machine-over-ssh) |
| Helper versions | otd's own helpers, kept at the version it wants | [Helper versions](#helper-versions) |
| Simlock pools and enrolled phones | **Not built** | [Simlock pools: not built](#simlock-pools-not-built) |

A request goes one way: the UI (`crates/ui`, logic in `crates/app-core`), `ot-mcp --devices` or `ot device` calls
`devices.*` on otd (`crates/service`), which uses `ot-devices` (`crates/devices`), which runs `simctl`, `emulator` and
`adb` here or through `ssh`. Nothing above `ot-devices` runs a platform tool.

### What it needs

| Device | otd's machine | Installed |
| --- | --- | --- |
| iOS Simulator | A Mac. On Linux and Windows only through a Mac over SSH | Xcode, opened once, and a simulator (Xcode › Settings › Components) |
| Android emulator | macOS, Linux or Windows | Android SDK Platform-Tools, the Android Emulator and an AVD |
| Android phone | macOS, Linux or Windows | Platform-Tools; USB debugging on, or Wireless debugging (Android 11 or later) paired with `adb pair` |
| Any, on another machine | Any with `ssh` | The same tools on that machine, and a login that asks for nothing |

Nothing needs ffmpeg, Node, a JDK or the Screen Recording grant. Xcode is looked for at `DEVELOPER_DIR`, where
`xcode-select` points, then in `/Applications`; the Android SDK at `ANDROID_HOME`, `ANDROID_SDK_ROOT`, its usual folder for
the system, then on `PATH`. A missing tool is a normal state: its devices are not listed, and the pane and Settings ›
Devices say what to install.

### Limits

- **iPhones and iPads** are simulators only: a real one cannot be shown or driven. watchOS and tvOS simulators are not
  listed, nor are simulators whose iOS version is not installed any more.
- **iOS relies on private Apple frameworks**, so an Xcode update can break it. The fallback is an XCUITest runner
  ([Rejected](#rejected)), which is not built.
- **An Android phone** is only attached to: it is turned on, off and folded by hand, and has no mock location.
- **Starting and shutting down** is for clients on otd's own machine, not paired ones. An agent may start a device too, and
  shut down only one its thread started. Only a client on otd's own machine changes the machines and the agents' setting.
- **Text without a key** on the device's keyboard is pasted, which replaces the device's clipboard.
- **A thread** has one tab per device. An emulator otd started keeps running when otd stops.
- **Loop runs** get no devices.
- **No video codec.** Frames are JPEG, so a busy screen costs bandwidth.

**Not tried on hardware or for real yet**, though the code is there: any Android phone; Android versions other than 16;
a foldable while its picture changes shape; an iPad or an iPhone with a Home button; Intel Macs; otd on Linux or Windows; a
second computer over SSH; a real iPhone, Wi-Fi or Tailscale as the viewer; a real agent's turn (scripted agents and `ot device`
were). The iOS app also runs on iOS 27, checked only in a simulator (27.3, on 2026-12-28); watching a device from it was
tried on iOS 26.4 only.

## How the code does it

`DeviceHost` (`crates/devices`) finds, boots, attaches to and shuts down devices, and `DeviceHost::open` gives a `Screen`.
`Screen::watch(size)` gives a `Viewer` with JPEG frames (base64, width, height, time) and `Screen::send` takes an
`Input`. Both platforms work through a **helper**: a process that reads one command a line and writes messages,
in the same protocol for both (`src/wire.rs`).

| | Helper | Where it comes from |
| --- | --- | --- |
| iOS Simulator | `src/simulator/`, run as `otd --simulator-helper <udid>` | otd itself, so nothing is built or installed on first use |
| Android | `android/DeviceServer.java`, run on the device with `app_process` | Compiled into otd; pushed when the device does not have this version |

- Everyone who opens a device shares one `Screen`. The helper lives as long as somebody holds it. It is told to
  show frames only while there is a viewer, and gets the largest size the viewers ask for.
- A viewer always gets the newest frame, so a slow one skips those it had no time for. One that joins starts with the newest frame, because
  an unchanged screen sends none.
- Positions are fractions of the frame, so they do not depend on its size. Frames are upright: one of a turned device
  is wider than high, and its positions are fractions of it as it is shown.
- The server's file on the device is `/data/local/tmp/ot-device-server-<hash>.dex`. Its SHA-256 is checked on each
  connection, see *Helper versions*.
- After editing `DeviceServer.java`, run `cargo xtask device-server` (needs a JDK, which Android Studio has, and an
  Android SDK with a platform and build-tools) and commit the `.dex` and `source.sha256`. A test fails until you do.

| Input | iOS Simulator | Android |
| --- | --- | --- |
| Tap, drag, keys | yes | yes |
| Scroll | A drag that stays down until the wheel rests for 120 ms | A mouse wheel event |
| Text | US keys; anything else is pasted, which replaces the simulator's pasteboard | Keys; anything else is pasted, which replaces the clipboard |
| Home, Power, Volume | yes | yes |
| Recents | Home pressed twice within about 120 ms | yes |
| Rotate | yes | yes; switches auto-rotate off on the device |
| Fold, unfold | no | Foldable emulators only, with `adb emu fold` and `unfold` |
| Back | **no such button**: an error that says so | yes |

### Helper versions

Each helper has a **pin**, the one version this otd uses (`src/helpers.rs`). `keep_current` compares what is installed with it
before the helper is used: a missing or other version is installed, looked for again, and only then are the old ones
removed. A failure leaves the old version and says why. So an otd update updates its helpers the next time they are used.

| Helper | Where | Pin |
| --- | --- | --- |
| Simulator helper | Inside otd on its own machine, so it always fits | otd's version |
| Android helper | On each Android device | The first 12 digits of the SHA-256 of the `.dex` compiled into otd |
| Both | On a machine over SSH, in `~/.openthrottle/devices/<pin>` | otd's version and the start of its program's SHA-256 |

- An otd marks its folder on another machine with an empty `.used-by-<id>`; the id is in `device-helpers-id` in its data
  folder. A folder with another otd's mark is never touched, so two of them (a release and a nightly, or two Macs) do not
  remove each other's helpers. The folder an otd leaves that is not used any more stays.
- While a helper is installed, a stream sends `preparing` with what is going on, which the pane shows, and the machine's row in
  Settings › Devices says it.
- **Settings › Devices › Check versions** (`devices.versions.check`) shows, for this machine and each one over SSH, Xcode,
  `simctl`, the Android platform-tools, the emulator, and each helper's installed and wanted version. It installs
  nothing. **Update now** (`devices.versions.update`) does it at once instead of before the next use. An Android device is listed
  only while it runs.

### Settings, permissions and the app in front

`DeviceHost::controls`, `change` and `inspect` (`src/controls/`, `src/host/controls.rs`) are what the pane's Tools
drawer uses. Everything here was tried on an iPhone 18 Pro with iOS 27.2 and an Android 16 emulator; no phone was connected.

| | iOS Simulator | Android |
| --- | --- | --- |
| App in front | The helper's `app` gives its process, `launchctl list` in the simulator its bundle id | `dumpsys activity activities` |
| Accessibility tree | The helper's `tree`, in points; 22 elements of Safari in 0.6 s | `uiautomator dump`, in pixels; 2 to 3.5 s |
| Dark mode, text size | `simctl ui appearance`, `content_size` | `cmd uimode night`, `font_scale` |
| Accessibility | `simctl ui increase_contrast`; VoiceOver. No layout bounds, no touches | `debug.layout`, `show_touches` |
| Location | `simctl location set`, `clear` | `adb emu geo fix`, longitude first: emulators only |
| Permissions | `simctl privacy`, which does not say how they stand | `pm grant`, `revoke`, `clear-permission-flags`; read from `dumpsys package` |
| Push | `simctl push` with the payload in a file | no |
| Orientation, Wi-Fi, mobile data, airplane mode | no | `user_rotation`, `svc`, `cmd connectivity` |

- What a device lacks is in the answer with the reason, and `change` refuses it before anything runs. App and permission ids
  and values from a list are checked before they reach a command line, because `adb shell` hands its text to a shell.
- **VoiceOver** has no `simctl` option. On is `VoiceOverTouchEnabled` in the `com.apple.Accessibility` defaults plus
  `launchctl start com.apple.VoiceOverTouch`, both through `simctl spawn`; its state is whether that job has a process. The
  first time, iOS shows a dialog about its gestures.
- `simctl push` fails with "Source is not authorized" until the app may show notifications; the error says so.
- Layout bounds need apps told that a property changed: `service call activity 1599295570`.
- A phone connected over Wi-Fi does not offer its network toggles: they would cut it off.
- An Android app sees a new location only once something asks for GPS.

### Through otd

`devices.*` on `OtApi` (`crates/api/src/devices.rs`, served by `crates/service/src/devices.rs`):

| Method | Does | A paired device may |
| --- | --- | --- |
| `devices.status`, `devices.list` | What each kind needs, with fix text; the devices | yes (`read`) |
| `devices.start`, `devices.stop` | Boots, shuts down | **no**: only a client on otd's own machine |
| `devices.sources.list` | The machines used over SSH and how each stands | yes (`read`) |
| `devices.sources.add`, `devices.sources.remove`, `devices.sources.test` | Add or forget one; look at what is there | **no** |
| `devices.versions.check` | The versions of the tools and of otd's helpers on every machine | yes (`read`) |
| `devices.versions.update` | Installs a helper's wanted version now, waiting 45 s at most: `false` means ask again | **no** |
| `devices.attach` | Waits until a device is ready, 45 s at most (a client gives up on an answer after 60 s) | yes (`read`) |
| `devices.stream`, sending `devices.frame` | `attached`, `state`, `preparing` while a helper is installed, `frame`s, `closed` with the reason. It waits for a device that is still starting | yes (`read`) |
| `devices.screenshot` | A full-size PNG from `simctl io screenshot` or `screencap`, so it does not disturb a stream | yes (`read`) |
| `devices.input`, `devices.button`, `devices.rotate`, `devices.fold`, `devices.resize` | Input, by fractions of the frame; a quarter turn; folding; another size for a stream | yes (`operate`) |
| `devices.controls`, `devices.inspect` | The settings, how each stands and the app in front with its permissions; that app's accessibility tree | yes (`read`) |
| `devices.change` | A setting, the location, a permission, a test push | yes (`operate`) |
| `devices.agent.list`, `devices.agent.act` | What an agent does with devices, see *Agents* | `act` no: agents, and a shell on otd's own machine |
| `devices.agent.takeControl`, `devices.agent.handBack` | Take a device from the agent that uses it; give it back | yes (`operate`) |
| `devices.tabs.subscribe`, sending `devices.tabs.changed` | The devices open in a thread's Devices pane | yes (`read`) |
| `devices.tabs.open`, `devices.tabs.close`, `devices.tabs.select` | Change them. The device itself is left as it is | yes (`operate`) |

- Closing the last stream ends the frames, never the device.
- Input needs no stream. The connection it makes is kept for 30 s after the last input, so the steps of a drag
  share one. A drag's steps have to be sent one after another, each after the answer to the one before.
- Agents may call only `devices.agent.list` and `devices.agent.act`; every other method is `AGENT_DENIED`.
- **Settings › Devices** (`crates/app-core/src/devices_settings.rs`) shows `devices.status` with its fix texts and holds
  **Agents can use devices** (`devices.agentsAllowed`: global, off by default, written only by a client on otd's own
  machine). A Devices pane sends `PaneShown`; until the setting has been written once, the view's `setup` is the
  question to ask there, and either answer writes it.
- **A thread's Devices pane** (`crates/app-core/src/devices_pane.rs`, drawn by `crates/ui/src/devices_pane.rs`) has a tab
  per device, kept in `chat_device_tabs`. It streams the selected device only while the pane is on screen. Picking a
  device that is off starts it; a tab that comes back after a restart offers Start instead of starting its device.
  Closing a tab ends its stream and leaves the device running.
- **Over the chat** (`crates/app-core/src/devices_pane/float.rs`, drawn by `crates/ui/src/devices_pane/float.rs` in the box
  of the agent's browser tab, `FloatingBox`). A device the thread's agent opens floats there, or opens the Devices pane when
  Settings › Browser's Agent tabs says so (`browser.agentTabsFloat`). Float over chat does it for a device the user opened,
  and Open in pane puts it back. The pane and the floating device share one model and one stream, so nothing floats while
  the pane is on screen. A client follows the tabs of the thread on screen all the time (`devices.tabs.subscribe`).
- **A narrow window** (the iOS app) floats nothing: a button above the composer opens the pane, while the thread has a
  device open.
- **The Tools drawer** (`crates/app-core/src/devices_pane/drawer.rs`) stands beside the screen, or under it in a narrow pane.
  It reads `devices.controls` once the screen shows and after each change, and sends changes one after another. The tree is
  read only when Inspect app is pressed; touching the device takes the outline away, since what it was on may have moved.
- `otd --devices fake-no-android` is the same without an Android SDK.
- `otd --devices fake [--devices-log <file>]` has four made-up devices (`crates/devices/src/fake.rs`), for tests and
  `cargo xtask verify-app`. Only the tools under `Finder` and `Runner` are fake.

### The toolbar

A button the device cannot use is disabled, with the reason in its tooltip (`DeviceTool` and `reason` in
`crates/app-core/src/devices_pane.rs`).

| Button | iOS Simulator | Android emulator | Android phone |
| --- | --- | --- | --- |
| Home, Recents, Rotate left and right | yes; Recents is the app switcher | yes | yes |
| Back | no | yes | yes |
| Fold, Unfold | no | a foldable one | no: by hand |
| 3D view, Tools | yes | yes | yes |
| Float over chat | in a wide window | in a wide window | in a wide window |
| Power off | on otd's own machine | on otd's own machine | no: by hand |

- Power off asks first, then calls `devices.stop`.
- Rotating turns the device; the picture turns only when the app in front does, so an iPhone's Home screen stays upright.
  On Android it switches auto-rotate off and leaves it off.
- Fold and Unfold are two buttons, because otd does not know whether a device is folded.
- The 3D view only changes how the frame is drawn. Dragging there turns the picture instead of touching the device, and a
  double-click sets it straight.

### Another machine over SSH

Settings › Devices › Add source › Machine over SSH adds a Mac or a Linux machine by an alias from `~/.ssh/config` or as
`user@host[:port]`. Its simulators, emulators and phones then stand beside this machine's in the Devices pane, in the
agents' tools and in `ot device`. This is how an otd on Linux or Windows gets iOS Simulators: through a Mac.

- **How it works.** `DeviceHosts` (`crates/devices/src/machines.rs`) has a `DeviceHost` per machine. A remote one is the same
  code with an `SshRunner` (`src/ssh.rs`) in place of the runner that starts processes here, so `simctl`, `adb` and `emulator`
  run there and nothing above the runner knows. A device's id says where it is: `ssh://studio/ios:<udid>`.
- **The connection** is the system's `ssh` with `BatchMode=yes` and the user's own config and keys. It never asks for a password
  or a host key: connect once with `ssh <host>` in a terminal first. Every command, and the frames, share one control
  connection per machine, the one a linked machine uses (`crates/ssh`). Windows' OpenSSH has no control connections, so an otd
  there connects for each command.
- **Test connection** looks once and changes nothing: SSH, the system, Xcode with `simctl` (on a Mac), the Android SDK, `adb`
  and `emulator`, each with what to do when it is missing.
- **Helpers.** The first list of a machine also puts otd's helpers there, in `~/.openthrottle/devices/<version>-<hash>`: the
  Android server's `.dex`, and on a Mac with Xcode the program that streams simulators. That is this otd when it
  is a Mac program for the same processor, else the `otd` in `ot-cli-<version>-macos-<arch>.tar.gz` (`arm64` or `x86_64`, so Apple
  silicon and Intel Macs) from the release of the same version, whose checksum is checked before it is copied. A version that
  was not released (an otd built from source) or has no build for that Mac says so, and simulators there do not stream. Each copy
  is checked by its SHA-256 when it arrived, and replaces the copy of an older version (*Helper versions*). Removing a machine leaves the folder: delete it there by hand.
- **Out of reach.** A machine that does not answer shows the devices it had, marked Offline, with what `ssh` said. They are kept
  in `device_sources`, so this holds after a restart too. A list waits 4 s for a machine; one slower than that shows up in the next.
- **`localhost` is the other machine.** A simulator there cannot open a dev server that runs here until its port is forwarded,
  which otd does not do by itself. The pane says so once per machine, with the command to run on otd's machine:
  `ssh -R 3000:localhost:3000 <host>`. An Android emulator then opens `http://10.0.2.2:3000`, as it always does for the
  machine it runs on; a phone needs `adb reverse` there too.
- **An app to install** (`device_install`) is copied there first.
- An emulator started on another machine goes on when the connection ends. Its log is in `~/.openthrottle/devices/run`.
- **Who may.** Only a client on otd's own machine adds, tests or removes a machine. Paired clients see the list and use the
  devices as they use this machine's. Agents use the devices and cannot change the list.
- `otd --devices fake` answers for any name: `nowhere` refuses the connection, `locked` accepts no key, `attic` goes away once
  it was listed, `linux-box` has no Xcode.

Tried on 2026-12-27 through an `sshd` on the same Mac (127.0.0.1), with an iPhone 17 on iOS 27.3: the connection test, the
helper's copy, boot, frames, a drag (19 frames in 20 steps, 0.44 s), a screenshot and the tree. The first frame came 36 s after
the simulator said it was ready, with a debug `otd` of 320 MB to copy first. Not tried: a second computer or a real network, an
Android device over SSH, a Linux host, the copy from a release, and an otd on Linux or Windows. To try a machine:

```bash
OT_DEVICE_SSH_HOST=<host> OT_DEVICE_HELPER=<otd that runs there> OT_DEVICE_UDID=<simulator> \
  cargo nextest run --workspace --run-ignored only --no-capture -E 'test(a_real_machine_over_ssh)'
```

### From a phone or another computer

A paired iPhone, and an ot-app started with `OT_SOURCE=remote`, use the same methods over the paired TLS connection
([remote-access.md](remote-access.md)). There is no second channel and no video codec: a frame is a JPEG in a
`devices.frame` message. The constants are `LOCAL_CAP` and `REMOTE_CAP` in `crates/service/src/devices.rs`:

| Viewer | Longest side of a frame | Frames a second |
| --- | --- | --- |
| On otd's own machine | 4096 px | about 60, as many as a device sends |
| Paired | 1280 px | 20 |

- **Size.** A viewer asks for the size of its pane, and otd holds that to the caller's cap. The device then streams at the
  largest size any viewer is allowed. When that is more than a paired viewer may have, because someone watches on the
  computer too, otd makes that viewer's frames smaller.
- **A slow connection** gets fewer frames, not late ones: while more than two messages wait for the connection, otd holds
  the next frame back, and then sends the newest.
- **Traffic.** A busy screen at the phone's size is roughly 100 KB a frame, so up to about 20 Mbit/s. A still screen sends
  nothing.
- **On the iPhone** a finger on the picture is a finger on the device: a tap, or a drag. The button in the picture's corner
  brings up the keyboard, and what it types goes to the device. The picture shrinks to end above the keyboard.
- A paired client cannot start a device or power it off. The list says so, and puts the running devices first.
- **No counterpart to T3 Connect.** OpenThrottle runs no hosted relay (ADR-01), so there is no service of ours that carries
  video. Use the local network or Tailscale. The relay you can deploy yourself (off by default) carries every paired
  connection, a device's stream too, but its cap of 2 GiB a day is used up by some 15 minutes of a busy screen.

Tried on 2026-12-27 with the iOS app on an iPhone 17 simulator (iOS 26.4), paired to an otd on the same Mac: an Android 16
emulator and a simulator listed and watched, and on the emulator taps, a drag, typing and deleting. Not tried over
Wi-Fi, Tailscale or a relay, nor on a real iPhone.

### Agents

An agent uses devices through `ot-mcp --devices` (the `devices` server) or `ot device <verb>`. Both send the same
`devices.agent.act`, so neither runs `simctl` or `adb`. The code is `crates/service/src/agent_devices.rs`.

| Tool | Command | Does |
| --- | --- | --- |
| `device_list` | `ot device list` | The devices, with what is open and what the user holds |
| `device_open` | `open` | Starts it if needed, waits until it is ready, adds it to the thread's Devices pane |
| `device_screenshot`, `device_inspect` | `screenshot`, `inspect` | A picture, scaled down for a model; the accessibility tree as text, with each element's position |
| `device_tap`, `device_swipe` | `tap`, `swipe` | Positions are fractions of the picture, 0 to 1 |
| `device_type`, `device_press`, `device_rotate` | `type`, `press`, `rotate` | Text; a button or a key; a quarter turn |
| `device_install`, `device_launch` | `install`, `launch` | An `.app` folder or an `.apk` file by its absolute path (`simctl install`, `adb install -r`); an app by its id (`simctl launch`, or `am start` on the activity behind its icon) |
| `device_close` | `close` | Gives the device up; it shuts it down only when asked, and only a device this thread started |

**Two switches.** An agent gets devices only while Settings › Devices › Agents can use devices is on and the thread's own
Devices switch, beside the message box, is on (`chats.devices`, `chat.setDevices`, off by default). An agent can set neither, and a
thread it starts begins with the switch off. Loop runs get no devices.

**The grant.** Each turn that may use devices gets a token of its own, in `OT_DEVICES_GRANT`. It names the thread and
ends with the turn. Both switches are read again on every call, so turning one off stops an agent mid-turn. Without
a grant only a client on otd's own machine is answered: that is the user's own shell.

**How each agent reaches devices:**

| Agent | Through | Told about it by |
| --- | --- | --- |
| Claude Code, Codex, Cursor, Copilot, Cline, OpenCode, local models, Pi, Hermes, goose | The `devices` MCP server | Its system prompt, and the tools themselves |
| Grok | `ot device` in its shell | Its system prompt (a flag) |
| Antigravity | `ot device` in its shell | The start of its prompt |

A driver that takes MCP servers but was not given this one (no `ot-mcp` beside otd) is told the commands instead. On
Grok and Antigravity the switch works too, and its tooltip says that the agent takes no MCP servers and uses `ot device`.

**Take control, hand back.** An agent has to open a device in each turn before it uses it. The Devices pane then says that an
agent uses it, with Take control. Touching the device or typing on it takes control too. While the user holds it, the
agent's input is refused with a message, and a swipe under way stops; it may still take screenshots and read the
tree. Hand back gives it back, and the agent's next result says that the screen may have changed. The hold also ends
when the turn ends, the tab is closed or the thread is archived.

What a device shows is wrapped as untrusted content, as a web page is.

Tried with `ot device` on 2026-12-27: every verb but `type` on an iPhone 17 with iOS 27.3, and open, launch, press and screenshot on an
Android 16 emulator. There `inspect` failed once just after the emulator started ("null root node returned"). No
`.apk` was installed and no phone was connected.

### Trying a device by hand

On a device that runs:

```bash
cargo run --example device_screen                                  # lists the devices
cargo run --example device_screen -- <id> wait:1000 tap:0.5,0.5 button:Home fps:3 shot:/tmp/a.jpg
```

### Simlock pools: not built

Nothing in apex talks to [Callstack Simlock](https://incubator.callstack.com/simlock) yet, neither its device pools nor its
enrolled phones. Its docs were read on 2026-12-27 (npm 0.12.0, repository commit `13da8bd`), and **the screen stream is not
documented well enough to implement against**.

**What is missing.** `GET /v1/leases/{id}/stream` is documented as "H.264 frames in Simlock's own framing, made for the
console's player", with its headers (`simlock-stream-codec`, `-width`, `-height`, `-fps`). The guide, the HTTP reference and
`llms-full.txt` do not give:

- how a frame is delimited: the size of the header, the length's width and byte order, and what it counts;
- the tags, except `0x07` (the lease ended). The meta frame a client is told to read has neither its tag nor its fields;
- the form of the H.264 payload (Annex B or length-prefixed) and how the parameter sets arrive;
- the body when the codec is `mjpeg`, or any promise that the framing stays the same.

A smaller gap is input: the payload of `0x04` (button), `0x0b` (scroll) and `0x10` is not given. The page says they follow
"expo serve-sim's format" without a link to a description of it.

**What is documented well enough:**

| Need | Simlock |
| --- | --- |
| Sign in | `Authorization: Bearer slk_…`, from `simlock --gateway token create --role agent` |
| List | `GET /v1/status` (devices, capacity, own leases), `GET /v1/catalog` (what can be asked for) |
| Lease | `POST /v1/lease-requests`, then `GET /v1/lease-requests/{id}?wait=60` until `granted` |
| Keep and return | `POST /v1/leases/{id}/renew`, `DELETE /v1/leases/{id}` |
| Touch, keys, rotate | `/v1/leases/{id}/input` (a WebSocket, but for the payloads above), `POST /v1/leases/{id}/rotate` |
| Agent tools | `POST /v1/leases/{id}/exec` (`simctl`, `adb`), `/v1/leases/{id}/files` |

**Decided on 2026-12-27 (user):** the framing is not taken from Simlock's source. The repository is MIT and the framing is
short, but it is presented as made for Simlock's own console, so an update could break apex without notice. apex waits
until Callstack documents the stream. Both parts, device pools and enrolled phones, are in plan
`01a2ba6c-677c-75d1-957b-ec2d985fc580`, blocked until then. Read the docs again when it starts: the API may have moved on.

**Open when that plan starts:**

- **Where H.264 is decoded.** otd sends JPEG frames, so it would have to decode a pool's stream: VideoToolbox can on a Mac,
  while Linux and Windows need a decoder such as `openh264`, which was turned down below because it adds C++ to every build.
- **A lease is asked for by model, not by device.** The request takes a platform, a model or class and an OS, so a listed
  device cannot be picked by its id: the pane has to offer kinds, not the pool's individual devices.
- **One token holds one lease at a time** unless the operator raises `lease.maxPerRequester`.
- **An agent token is shell access to the pool's workers**, in Simlock's own words, so it must stay in otd.

## The choice

| Device | Frames | Input | Frames per second | Tap to JPEG frame | Needs installed |
| --- | --- | --- | --- | --- | --- |
| iOS Simulator | CoreSimulator framebuffer (an `IOSurface`), scaled and encoded on the Mac | SimulatorKit HID messages | 59 | 41 and 49 ms median in two runs | Xcode |
| Android emulator | otd's on-device server: a mirrored display encoded to JPEG on the device | The same server, `injectInputEvent` | 60 | 74 ms median, 89 ms p90 | SDK Platform-Tools and Emulator, a system image |
| Physical Android device | The same on-device server | The same server | **Not measured on a phone**; 60 on the emulator | **Not measured on a phone**; 74 ms on the emulator | SDK Platform-Tools, USB debugging on |

- Nothing needs ffmpeg, Node, a video decoder or an install beyond Xcode and the Android SDK.
- **No XCUITest runner is needed.** HID covers touch, typing and buttons, and the accessibility tree
  comes from CoreSimulator too. So there is no first-use build on iOS.
- The Android server is a 16 KB `.dex` inside otd. The user needs no JDK.
- No phone was connected when this was measured. Check fps and latency on a real one before calling
  physical devices done: its encoder speed and the USB or Wi-Fi link are the unknowns.

### How it was measured

On 2026-12-26, on an M1 Max (10 cores, 64 GB), macOS 27.2.1, Xcode 27.3, Emulator 35.5.10. Simulator: iPhone 17
on iOS 27.3. Emulator: Android 16 (API 36), arm64, 1080 × 2400, 4 cores, headless with `-gpu host`.

- Frames were JPEG, quality 60, 1000 px tall (460 × 1000 on iOS, 450 × 1000 on Android), which stands in
  for the pane's size. The page shown animated constantly in Safari or Chrome.
- Latency runs from sending touch-down to holding the encoded JPEG in which a page changed colour, for 19 or 20
  taps. It includes the browser's own work, but not otd's RPC or drawing in the app.
- Other work shared the Mac. CPU idle was 53 to 75 % when the runs in the tables began, unless a row says
  otherwise.
- The probes were throwaway Objective-C, Java and Rust programs. They were deleted, not kept as examples;
  what they established is below.

The two iOS runs had a p90 of 71 and 199 ms and a worst tap of 97 and 693 ms, so expect an occasional slow one.

Other results for the chosen paths:

| Case | iOS Simulator | Android server |
| --- | --- | --- |
| Colourful page, scrolling fast | 53 fps, 116 KB a frame | 59 fps, 70 KB a frame |
| Same page, 900 × 2000 | not measured | 54 fps, 179 KB a frame |
| Older or slower setup | iOS 18.1: 52 fps, 51 ms | Software rendering, CPU 20 to 33 % idle: 22 to 25 fps, 234 and 295 ms in two runs |

Neither path sends frames for an unchanged screen.

## iOS Simulator

macOS only. It uses two private Apple frameworks, loaded at run time. No Screen Recording grant or
Simulator window is needed, and it works with a simulator started headless by `simctl boot`.

- `/Library/Developer/PrivateFrameworks/CoreSimulator.framework`
- `SimulatorKit.framework` in Xcode's `Contents/SharedFrameworks` (Xcode 27.3). Older Xcodes are expected
  to have it in `Contents/Developer/Library/PrivateFrameworks`, so look in both, starting from `xcode-select -p`.

**Device.** `SimServiceContext sharedServiceContextForDeveloperDir:error:`, then
`defaultDeviceSetWithError:`, then the entry in `devices` whose `UDID` matches.

**Frames.** In `device.io.ioPorts`, take the port whose `descriptor` has a non-nil `framebufferSurface`;
the other screens return nil. Register with
`registerScreenCallbacksWithUUID:callbackQueue:frameCallback:surfacesChangedCallback:propertiesChangedCallback:`,
and replace the surface when the second callback says it changed. The probe scaled and encoded with
CoreImage in 7 ms a frame.

**Input.** Create `SimulatorKit.SimDeviceLegacyHIDClient` with `initWithDevice:error:` and send with
`sendWithMessage:freeWhenDone:completionQueue:completion:`. SimulatorKit's C functions build the messages:

| Input | Call |
| --- | --- |
| Touch | `IndigoHIDMessageForMouseNSEvent(CGPoint *point, CGPoint *second, uint32 target, NSUInteger type, uint32 edge, CGSize size)`: target `0x32`; type 1 down, 6 drag, 2 up; `second` is NULL; the point is divided by `size`, so size 1 × 1 takes fractions of the screen |
| Key | `IndigoHIDMessageForKeyboardArbitrary(uint32 usage, uint32 direction)`: a USB HID usage; direction 1 down, 2 up |
| Home, Lock | `IndigoHIDMessageForButton(uint32 button, uint32 direction, uint32 target)`: button 0 Home, 1 Lock; target `0x33` |
| Volume | `IndigoHIDMessageForHIDArbitrary(uint32 target, uint32 page, uint32 usage, uint32 direction)`: target `0x33`, page `0x0c`, usage `0xe9` up, `0xea` down |

- The touch function returns NULL for a drag within about 16 ms of the last event. Skip that move; never send NULL.
- `edge` has to be 3 for a drag that starts at the bottom edge, or iOS does not swipe Home up. Swipes from the
  top and the left edge work with 0.
- Keys are key positions, not characters. Text outside the US layout goes through the simulator's pasteboard
  (`simctl pbcopy`, with a UTF-8 locale) and ⌘V.
- The three callbacks are passed to another process by their block signature. A block without one (what
  `RcBlock::new` makes) throws, so each is given its own.

**Rotate.** `lookup:error:` on the device for `PurpleWorkspacePort`, then a 112-byte Mach message with id
`0x7b`: `50 | 0x20000` at offset `0x18`, `4` at `0x48`, the `UIDeviceOrientation` at `0x4c`. The framebuffer
stays in portrait. The descriptor's `screenProperties.uiOrientation` (a `UIInterfaceOrientation`) says which way up the
app on it is, and the third callback says when that changed. So the helper turns each frame upright and maps input
back (`src/simulator/turn.rs`). An app that does not turn, such as the Home screen of an iPhone, leaves the picture as it is.
The swipe Home needs the edge that is at the bottom of the picture: 3 upright, 2 turned left, 4 turned right (1, upside
down, is inferred). Checked on an iPhone 17 with iOS 27.3.

**Accessibility tree.** `AXPTranslator` in the system's `AccessibilityPlatformTranslation.framework`, with a
bridge delegate that passes each request to the device's
`sendAccessibilityRequestAsync:completionQueue:completionHandler:`. The Home screen's 14 elements, with role,
label and frame in points, took 43 ms; the first read of a session took 0.2 to 3.3 s. In Safari only the browser's own controls came back, not the page.

**Run it in a helper process, not inside otd.** Apple can change these frameworks in any Xcode, and a
crash in one must not take otd down. A helper can also be copied to an SSH Mac host. If a class, function
or selector is missing, report iOS Simulators as unsupported on that Xcode, naming what was missing.

## Android: the on-device server

One path for emulators and phones, over `adb` alone, so it also suits an SSH host. It is our own code, the way scrcpy
(Apache-2.0) does it, with none of scrcpy's.

- **Start.** `adb push` the `.dex` to a versioned name in `/data/local/tmp`, then
  `adb shell -T "CLASSPATH=<dex> exec app_process / DeviceServer"`. It runs as the `shell` user; no app
  is installed and no permission asked. It exits when the connection closes.
- **Frames.** The hidden static `DisplayManager.createVirtualDisplay(String, int width, int height, int
  displayIdToMirror, Surface)` mirrors the screen into an `ImageReader`; `acquireLatestImage` drops stale frames and
  `Bitmap.compress` makes the JPEG. **Keep the `ImageReader` and the display in static fields**: held only by a
  local, the reader was garbage collected and the stream stopped after a second or two.
- **Input.** `InputManagerGlobal.injectInputEvent` (`InputManager` on older versions) with a `MotionEvent`
  or `KeyEvent`. Text goes through `KeyCharacterMap.getEvents`, which returns null for characters with no key;
  those go through the clipboard and key code 279 (paste). Home, Back, Recents, Power and volume are key codes
  3, 4, 187, 26, 24 and 25.
- **Rotate.** The server sets `user_rotation` and switches `accelerometer_rotation` off, for emulators and phones alike:
  `adb emu rotate` works only while auto-rotate is on. An app that does not turn stays as it is.
- **Fold.** `adb emu fold` and `unfold`. Tried on an Android 16 AVD with a hinge: its device state went from `OPENED` to
  `CLOSED` and back. `adb` succeeds even when the console answers `KO`, so the answer is read.
- **A changed screen.** The mirror keeps its size, so a rotated screen arrives letterboxed: the server
  looks at the screen's size five times a second and recreates the mirror when it changed.
- **Versions.** Only Android 16 was tried. Older ones may lack that `createVirtualDisplay`; the server then falls back to
  `SurfaceControl.createDisplay`, as scrcpy does. That path has never run.

**Start emulators with `-no-window -gpu host`.** Headless, `-gpu auto` picks software rendering, and
that costs more than the choice of path: gRPC frames went from about 185 ms to 65 ms with `-gpu host`. The
two were not run under equal load, so take the size of the gain as approximate. A Linux host with no
usable GPU has to stay on software rendering.

## Rejected

| Candidate | Measured | Why not |
| --- | --- | --- |
| iOS: `simctl io screenshot` in a loop | 1.5 fps (CPU 19 % idle at the end) | Too slow. Fine for a single screenshot |
| iOS: ScreenCaptureKit on the simulator's window | 57 fps for the whole window; the window showed another, stopped device, so not a measure of a simulator | Needs the Screen Recording grant and an open window, and captures whatever that window has selected. Xcode 27.3 has no Simulator.app; DeviceHub.app takes its place |
| iOS input: an XCUITest runner | Built in 13 s; tap to frame 127 ms; each `tap()` blocked for 375 ms; tree 181 ms | Three times slower than HID, no live drag, and a helper to build and keep current. It uses public API, so it is the fallback if Apple closes the private one |
| Android: `adb exec-out screencap` | 4 fps | Too slow. Fine for a single screenshot |
| Android: `screenrecord` H.264 with `openh264` | 60 fps, 101 ms (22 fps and 576 ms with software rendering on a busy Mac) | Slower to react, frames only, and adds a C++ decoder to every build. `openh264` is BSD-2-Clause, which `deny.toml` allows |
| Android emulator: gRPC `streamScreenshot` and `sendTouch` | 60 fps, 70 ms | As fast, but emulators only: a second protocol for a 4 ms gain, 1.3 MB of raw pixels a frame. By its own help text an emulator otd did not start asks for a signed JWT |
| Android input: `adb shell input` | 114 ms (gRPC frames), against 70 ms for gRPC touch | A new process per event, so no live drag |

If gRPC is ever used, never pass `-grpc <port>` alone: it listened on every interface with no authentication.
Adding `-grpc-use-token` bound it to 127.0.0.1 and required the token.

## Know before you build on this

- **A booted iOS 27 simulator inflates the load average.** It read 193 with the CPU 68 % idle, so
  `get_machine_load` says "heavy" on an idle Mac. Judge by idle CPU when measuring.
- `idb` (MIT) uses the same CoreSimulator interfaces and is the reference when an Xcode update breaks something.
- **A process with a raised nice value sleeps long.** Under an agent run (nice 5) a 30 ms sleep took up to 180 ms,
  so typing on a simulator is slower there than from otd. Do not time a gesture with sleeps if it has a deadline.
- Not tried: a notarised otd loading the private frameworks; Intel Macs; the iOS Siri
  button; an iPhone with a Home button; a foldable while it folds.
