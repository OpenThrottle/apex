# Reaching the daemon from your phone

`otd` serves your phone over TCP inside TLS (ADR-10, ADR-15). There is no account and no open router
port: the phone connects to your Mac over your **local network** or over **Tailscale** (or any other
private network), or, when you turn it on, through a **relay you deploy yourself** (see
[Reaching the Mac through a relay](#reaching-the-mac-through-a-relay-plan-01a2a1cb-r2)). The daemon is
**off the network by default**; you turn it on, and you pair each phone once.

## How it is secured

| Piece | What it does |
| --- | --- |
| Self-signed certificate | `otd` makes one the first time TCP is enabled and keeps it in `~/.openthrottle/apex/tls/` (`cert.pem`, and `key.pem` readable by you only). Delete the folder to get a new one; every phone then has to pair again. |
| Pinning | There is no certificate authority. The pairing QR code carries the certificate's SHA-256 fingerprint; the phone connects to that certificate and no other, and still checks that the server holds its private key. A different certificate fails the TLS handshake. |
| Pairing code | `pairing.begin` makes 32 random bytes shown as a QR code and as text. It works **once**, for **five minutes**, and only the desktop (a local client) can ask for one. The daemon keeps only its hash, in memory: a restart forgets every outstanding code. Five wrong codes in a minute lock pairing out for the rest of that minute and drop every outstanding code. |
| Device token | Exchanging the code returns a token, `<device id>.<64 hex digits>`, shown once. The phone keeps it in the iOS Keychain. The daemon stores only the SHA-256 of the secret half (in the `devices` table) and compares in constant time. A token authenticates only the device named in it. |
| Every TCP connection | The WebSocket upgrade must carry `Authorization: Bearer <token>`, checked against the `devices` table each time. The only exception is the pairing path `/pair`, which can call `pairing.complete` and nothing else. |
| Scopes | A device holds scopes, set when its code is made and changeable later (plan 01a2a1cb, R5): `read` (list and read everything, always held), `operate` (send messages, answer approvals and questions, start and stop runs, settle threads), `terminal` (project actions and terminals) and `admin` (settings, automations and their approvals, devices, folders, secrets). The presets are **Read-only** (`read`), **Standard** (`read` and `operate`) and **Full** (all four). Every RPC method is in exactly one scope's list (`DEVICE_READ`, `DEVICE_OPERATE`, `DEVICE_TERMINAL`, `DEVICE_ADMIN` in `crates/service/src/agent.rs`, and a test fails on a method in none), and a connection is registered with only its device's methods: anything else is `method not found`. So **Full** is the access level that allows terminals and project actions: open, type into, resize, clear, restart, stop and close a shell, and create, change, reorder, run and delete an action (plan 01a2bf3d). Read-only and Standard devices are refused all of it, and the app on one turns off New terminal, Run and the action editor, saying that the device needs Full access. That gives a Full device no new reach, since it can already start an agent chat at Full access, which runs any command as you. Other methods that only the local user may call stay refused to every device (`local_only`); they are listed under `admin`. With `admin`, `settings.set` and `settings.clear` take only the keys `SettingKey::admin_device_may_write` names: those of the scoped Settings pages (so they can be edited from a linked machine, plan 01a2bf4f), the host weights and the release track. A device paired before scopes existed is Full, so it can use terminals too: lower it in **Settings › Paired devices** if it should not. |
| Revoking | `ot devices revoke`, or Revoke in Settings, deletes the device: its token stops working at once, and its open connections are closed. Changing its access closes them too, and it reconnects with the new access. A call still under way gets one second to answer, then the connection is cut. From the moment of the change, nothing the device types reaches a shell. A shell it opened stays running in your terminal list, as it does when the device only disconnects. A phone can revoke only itself, and cannot start a pairing or stop the daemon. |
| Local clients | The CLI, the Mac app and `ot-mcp` use the Unix socket, mode `0600`, so only your user can connect. `otd` creates its data folder `0700`. `ot doctor` reports a socket that is open to others. On Windows the socket is a named pipe, whose access list lets in only your user and never the network, and clients refuse a pipe that another user made; the default data folder is open to you, the system and administrators. |

## Turn it on

Phone access is a setting of the daemon, off by default. Turn it on from the app or the terminal;
it applies at once (only the TCP listener starts, the daemon and its runs are not restarted) and is
saved, so it survives a restart and the macOS login item needs no extra arguments.

* **App:** Settings, **Phone access**. The switch is above **Paired devices**, and **Pair a phone**
  offers it too when it is off. The two address fields are optional (see below).
* **Terminal:**

  ```bash
  ot phone-access on                           # every interface, port 7420
  ot phone-access on --bind 192.168.1.20:7420  # one interface only
  ot phone-access off                          # stop listening; paired devices stay paired
  ot phone-access status [--json]
  ```

Turning it off closes the port and every open phone connection, and voids any pairing code on
show. Only a local client (the Mac app, `ot`, `ot-mcp`) may change the setting: a phone gets
`FORBIDDEN` (`phoneAccess.set`, error -32003), even for a paired device. The daemon's
`system.info`, `ot doctor` and the Settings screen show it, with what is listening and why it is not
if the saved address could not be bound (the daemon still starts then: a port in use must not
keep the login item from coming up).

Bind a private address, not a public one. `ot doctor` shows `phone access: on, listening on
0.0.0.0:7420` and the `tls pin`.

### Where the setting lives, and what overrides it

The setting is `phone-access.json` in the data folder (`~/.openthrottle/apex/`, mode 0600):
`{"enabled": true, "bind": "0.0.0.0:7420", "advertise": []}`. Missing fields take their defaults.
Precedence, highest first:

1. **`--tcp <addr>` or `OTD_TCP`** (with `--advertise` / `OTD_ADVERTISE`, and `OTD_TLS_DIR` for the
   certificate): decides that run, for development and CI. The file is ignored and not written, and
   `phoneAccess.set` is refused (an `INVALID` error naming the flag) until the daemon restarts without
   it. Unlike the saved setting, a flag that cannot bind is a fatal startup error.
2. **The file**, written by the app, `ot phone-access` or `phoneAccess.set`.
3. **Off.**

`ot daemon start -- --tcp 0.0.0.0:7420` therefore still works headless. For a headless server,
prefer `ot phone-access on` once.

### Run otd headless

On a machine without the app (a server, a script install), have the system's service manager run
`otd`, so it starts at login and restarts after a crash:

```bash
ot service install     # register and start it
ot service status      # which manager runs otd; exits 3 when none does
ot service uninstall   # stop it and remove the service; data is kept
```

- **macOS:** a launchd agent, `~/Library/LaunchAgents/ai.openthrottle.otd.plist`. It is refused
  while the app's login item runs `otd`; turn that off first. Do not keep both: installing the app
  later means running `ot service uninstall` first.
- **Linux:** a systemd user unit, `~/.config/systemd/user/otd.service`. systemd stops it when you
  log out unless the user lingers: `ot service install --linger` (`loginctl enable-linger`).
- **Windows:** the entry `OpenThrottle` in your startup apps (Settings > Apps > Startup), which starts
  `otdw.exe`: it runs `otd` without a window and starts it again after a crash. No administrator rights
  are needed. The app writes the same entry, so the two never run side by side.

#### When memory runs out

Agents yield to `otd`. Every agent CLI and loop gate command, with what it starts, runs 5 nicer than
`otd`, and on Linux with `oom_score_adj` 500, so the kernel kills one of them first.
`ot settings set agents.niceness <0-19>` changes the niceness for processes started afterwards; 0
turns both off. macOS has no OOM score, so only the niceness applies there.

The systemd unit also carries:

- `OOMPolicy=continue`: an agent killed by the kernel does not make systemd stop the whole unit.
- `ManagedOOMPreference=avoid`: asks `systemd-oomd` to pick other cgroups first. For a user unit it
  is honoured only where the monitored slice has the same owner, so it often has no effect.
- `OOMScoreAdjust=-100`: written only if `ot service install` finds that your user manager can
  apply it. Everything else `otd` starts, such as terminals, then inherits it too.

Agents stay in `otd`'s own cgroup, so `systemd-oomd`, which kills whole cgroups, would take them
together. If `otd` is killed anyway, it is a crash like any other: systemd restarts it, and chat
turns and plan runs resume.

`--db`, `--socket`, `--otd` and arguments after `--` change what the service runs; run
`install` again to replace it. `ot doctor` names the service manager.

Do not forward port 7420 on your router. The certificate and tokens make a stolen link useless
without the phone's token, but a daemon that drives coding agents on your machine should not be on
the public internet at all.

## Pair a phone

1. On the Mac, make sure phone access is on (above), open **Settings** in the app and choose
   **Pair a phone**, or run `ot pair`. Both show a QR code and the same text.
2. On the iPhone, open OpenThrottle. Choose **Scan QR code** (or paste the text) and tap **Pair**.
3. The code disappears from the Mac and the phone is listed under **Paired devices**.

Pick what the new device may do under **New device access** before choosing **Pair a phone**
(Read-only, Standard or Full; Full when you do not choose), or run `ot pair --access read-only|standard|full`.
Each device in **Paired devices** shows its access and a menu to change it without pairing again;
changing it closes the device's open connections, and it reconnects with the new scopes on the same
token. `ot devices list` prints each device's preset, `ot devices access <id> <preset>` changes it
and `ot devices revoke <id>` revokes it. The RPCs are `pairing.begin` (with `scopes`) and
`device.setScopes` (local, or a device with `admin`).

### Addresses and routes

The code is only as good as the addresses in it, so `otd` works the list out itself. Each address has
a **kind**: `lan` (a private address on the local network), `tailscale`, `vpn` (another private
address, on a tunnel interface) or `public` (an address you typed; never found automatically). With
the listener on `0.0.0.0` (the default) the list holds:

* what you typed (**Tell phones to use** in Settings, or `--advertise`), first, in the order typed;
* every LAN address of this Mac (loopback and link-local ones are left out);
* when Tailscale is up, the tailnet IPv4 addresses and the MagicDNS name, found with
  `tailscale status --json` (the `tailscale` command on `PATH`, or the macOS app's
  `/Applications/Tailscale.app/Contents/MacOS/Tailscale`). Nothing is typed for this.

A listener bound to one address advertises that address and what you typed. The pairing URL carries
the kinds: `ot-pair://<secret>/<fingerprint>?addr=<host:port>&kind=lan&addr=…&kind=tailscale`. A URL
without `kind=` (an older one) still parses, with each kind worked out from its address.

```bash
ot phone-access on --advertise my-mac.example.com:7420   # added to the ones found
```

### The list follows the Mac

A phone's stored list is only where it started. On **every connect** the app asks `endpoints.get`
(the `read` scope; every paired device may) and keeps the answer in memory and in its credentials
(`remote.json`, or a linked machine's file under `~/.openthrottle/apex/machines/`), keeping the
address that just worked last if the daemon does not list it. A phone paired at home therefore learns
the Mac's Tailscale address the first time it connects, and uses it when it is away: no re-pairing.
`phoneAccess.get` also returns the endpoints and Tailscale's state, and **Settings › Paired devices › Phone
access** shows both: *Connected as mac.tailnet.ts.net*, or *Not installed*, *Signed out*, *Switched
off* with what to do about it. Tailscale being absent is a normal state, not an error.

## At home

Put the phone on the same Wi-Fi as the Mac. iOS asks once for permission to find devices on the local
network: allow it. If the Mac has a firewall, allow incoming connections for `otd`.

## Away from home: Tailscale

[Tailscale](https://tailscale.com) gives the Mac and the phone a private network that works through
any router, with nothing opened to the internet.

1. Install Tailscale on the Mac and on the iPhone, and sign in to the same tailnet on both.
2. Pair as above. The code lists the Mac's LAN address and, because Tailscale is up, its tailnet
   address and MagicDNS name, so the phone uses the LAN at home and Tailscale anywhere else, with no
   address typed. A phone paired before Tailscale was set up learns it on its next connect.
3. Leave Tailscale connected on the phone. Tailscale ACLs can limit which devices reach port 7420.

The certificate is pinned by fingerprint, not by name, so a MagicDNS name or an IP works the same.

### Tailscale HTTPS: a real `ts.net` certificate

With HTTPS turned on for the tailnet (Tailscale admin console › DNS › HTTPS Certificates), `otd`
fetches a certificate for its `<host>.<tailnet>.ts.net` name with `tailscale cert`, keeps it in
`tls/tailscale/` beside the pinned certificate (the folder is 0700), asks again every 24 hours and
at start, and serves it **by SNI on the same listener**: a client that asks for exactly that name
gets it, every other name (an IP, `localhost`, another host) gets the pinned certificate. The
MagicDNS name is advertised as a `tailscale` endpoint with `"https": true` while the certificate is held.

This is the one place a certificate authority is trusted (it amends ADR-15, for the `ts.net` route
only). A client accepts a `ts.net` host in either of two ways, never any other:

* the daemon shows the **pinned** certificate (HTTPS is off, or the name did not match): accepted by
  fingerprint, as everywhere; or
* it shows a certificate the platform trusts **for that exact name**. The client then sends a fresh
  nonce to `GET /identity?nonce=<hex>` on the same connection, and the daemon answers with its pinned
  certificate and an ECDSA P-256 signature over `"openthrottle identity v1\0" + nonce` made with the
  pinned key. The client checks that the certificate hashes to the paired fingerprint and that the
  signature verifies; if not, the route fails at the TLS stage ("could not prove it holds the pinned
  key") and the next route is tried. A certificate from an authority alone is never enough.

Tailscale not installed, signed out, or HTTPS not enabled are normal states, not errors: nothing is
held, every route keeps working on the pinned certificate, and **Settings › Paired devices › Phone access**
shows a *Tailscale HTTPS* row: *On for mac.tailnet.ts.net*, or *Off* with the reason (HTTPS is not
enabled for your tailnet, the `tailscale` command was not found, Tailscale is not connected, or what
`tailscale cert` said). A renewal that fails keeps the certificate already held.

## Routes: racing and failback

Every way to the Mac is a **route** with a kind, best first: `lan`, `tailscale`, `vpn`, `public`
(then `ssh` and `relay`, the last resort; `ot_client::route::RouteKind`). One
connector, `ot_client::route` (`connect_routes`, `connect_pairing_routes`), is used by the app
(`RemoteConnector`), by linked machines (`machines::connect`) and by the pairing exchange, so none of
them tries addresses one by one any more.

* **Race.** The routes start in preference order, 250 ms apart (`STAGGER`), or sooner when the one
  before fails. The first to finish TLS, auth and the API check wins and the others are dropped. A
  dead LAN address therefore costs a quarter of a second, not a connect timeout. Routes that did not
  finish are not in the diagnostics; every one that did is, stage by stage.
* **Failback.** While the app runs on a route that is not the best one, it probes the better routes
  every 60 s (`PROBE_INTERVAL`, `Options::failback_interval`). One that answers within 1.5× of the
  current route's handshake time (and always when the difference is under 50 ms) takes over: the
  driver replaces the connection and subscribes again, as after a reconnect, so open screens carry on.
* **Shown.** The header's status reads *Connected · Tailscale*, Copy Diagnostics has a `Route:` line,
  and **Settings › Paired devices › Connection** has a *Connected over* row. A daemon on this Mac has none.
* **Pairing.** The code's addresses race too; the secret is spent only on the winner.

An `ssh` route dials through the host's forward and a `relay` route through the relay's WebSocket,
both by the match in `connect_routes`; each then does what any route does (pinned TLS, token, API
check).

## Reaching the Mac through a relay (plan 01a2a1cb, R2)

This **amends ADR-15**: away from home, a paired device may also reach the Mac through a relay, with no
router port opened and no private network. It is **off by default**.

* **A blind splice.** `otd` keeps one outbound WebSocket to the relay (`wss://<relay>/o/<account>`). A
  device dials `wss://<relay>/c/<account>`, and the relay pipes bytes between the two, a stream for each
  device, without reading them. Inside the pipe the device and `otd` run **the same pinned TLS
  session** as on any route, and `otd` checks the device token as on any route. The relay sees only
  ciphertext, sizes and timing; it holds no key that could read them, and a relay that lies about who
  it is gets a handshake that fails on the fingerprint, exactly as on the LAN. A wrong fingerprint is
  refused, a wrong or revoked token is refused by `otd`.
* **The account** is the hash of this Mac's own Ed25519 relay key (the Keychain, or a 0600 `relay-key`
  file beside the database where there is none). `otd` proves it holds the key by signing a challenge
  the relay sends; the relay keeps the public key the first time and refuses any other for that
  account. Nothing else is stored there. Each data folder has its own key (`relay/account-key` in the
  Keychain for the default folder, `folder/<hash>/relay/account-key` for another). With one shared key,
  as before 2026-12-30, two otds on a Mac with this on were one account: the relay keeps only the newest
  `otd` connection (it closes the other with 4002), so they replaced each other in turn and a device could reach
  the wrong one. An otd with `--db` elsewhere got a new account with that change: its paired devices need to
  connect once by another route to learn the new address.
* **Turn it on** in **Settings › Paired devices › Reach this Mac from anywhere**: the relay's address (the
  `wss://` URL of the Worker you deployed, shared with webhook delivery) and the switch. From a shell,
  `relay.set` is a local-only RPC (`{"enabled": true, "url": "wss://…"}`); a paired device cannot
  change it. The setting is saved in `relay.json` beside the database. With it off, `otd` opens no
  connection to any relay, whatever URL is saved.
* **The route** is advertised like the others: while it is on, `endpoints.get`, `phoneAccess.get` and a
  pairing code list `wss://<relay>/c/<account>` with kind `relay`, last. A device paired on the LAN
  learns it on its next connect, and uses it when nothing better answers. The status line then reads
  "Connected · via relay". A QR pairing code is still made where phone access is on (the listener
  makes it), but **asking for access by code** (`ot pair --request --host wss://<relay>/c/<account>`, or
  Request access in the app with that address) works through the relay alone: the request and the wait
  for its approval run through the same pinned handshake, and an admin device or the Mac approves it.
  A token minted for a linked machine over account-wide connect (R3) carries that machine's current
  endpoints, its relay's included, so the device can reach every linked machine away from home too.
* **Stages.** A relay attempt is recorded as *Relay* (the relay answers: name, TCP, its certificate,
  the WebSocket), *Mac at relay* (the relay has this Mac to splice to: a relay that closes the stream
  before a single byte comes back means the Mac is not connected), then *TLS* and *Auth* as on any
  route. The banner says which: "Can't reach the relay …" when the relay is down, and "The relay is
  reachable, but your computer is not connected to it" when it is not the Mac. When another route fails
  first, the same sentence is added to that route's.
* **The switch shows its state:** *On: this Mac is connected to the relay*, or *On, but not
  connected* with the error, and says that traffic is end-to-end encrypted and the relay cannot read it.
* **Caps**, per account, enforced by the relay (`ot-relay-wire`): 16 streams at once, 60 new streams a
  minute, 2 GiB a day either way. An account `otd` has not connected as for 30 days is dropped.
* **`ws://`** is accepted only to this machine (a relay run with `cf dev`, tests); anything else
  must be `wss://`.
* **Where the code is.** `crates/relay-wire` (`ot-relay-wire`) is the framing, the caps and the expiry,
  with no IO and no crypto, shared by everything below and tested natively. `applications/relay` is the
  Cloudflare Worker (workers-rs, a Durable Object per account), its own Cargo workspace so the native
  gate never needs the wasm target or Node. `crates/service/src/relay.rs` is `otd`'s end: each
  stream is fed into the TLS listener path (`serve.rs`, `Relayed`). `crates/client/src/relay.rs` is the
  device's end. The daemon tests run a real `otd` against an in-process stand-in built on the same hub.
* **Deploying it** is a step of yours: see [relay.md](relay.md#deploying-the-users-step-never-a-loops).

## Simulators, emulators and phones from a paired device

A paired iPhone or remote ot-app can watch and use the devices of the Mac it is paired with (**Devices** in a thread). The
picture goes through `otd` over the same pinned TLS connection as everything else, on the local network or Tailscale; no
other port is opened. Paired viewers get smaller and fewer frames than the Mac's own app: at most 1280 pixels at the
longest side and 20 a second. Watching and screenshots need `read`, touching and typing `operate`; starting a device or
shutting it down is left to the Mac.

There is no hosted relay for this, so T3 Connect has no counterpart here (ADR-01). The only relay is the one you deploy
yourself (above, off by default). A device's stream works through it as any call does, within its 2 GiB a day. More in
[devices.md](devices.md#from-a-phone-or-another-computer).

## Terminals on an iPhone or iPad

A paired device with Full access can use the Mac's terminals (**Terminal** in a thread's header). They are the same
terminals: a shell opened on the phone is in the Mac's panel too, and it keeps running when the phone goes away.

- **Layout.** On an iPhone, and on an iPad held upright, the open terminal fills the screen under the thread's header and
  ends above the on-screen keyboard. The chat is where it was when the terminal is hidden again. A window at least 1024 points
  wide keeps the bottom panel, whose top edge can be dragged with a finger.
- **Typing.** A tap brings the keyboard up. Autocorrect, capitals and smart quotes are off.
- **Keys.** The row over the keyboard has Esc, Tab, Ctrl, the arrows and Paste. Ctrl holds for the next key (Ctrl, then `c`, is
  ⌃C) and a second tap lets go of it. The arrows follow the program (vim and less ask for other codes than a prompt).
  iOS asks before Paste reads something another app copied. The row goes away when a key is pressed on a hardware
  keyboard, and comes back with the on-screen one.
- **Paste and select.** A long-press opens a menu with Paste and Select Text, and Copy and Add to chat while something is
  selected. Paste reads the clipboard only then, and is off in a terminal that takes no input. For text another app copied, iOS
  shows a Paste bubble of its own to press. Select Text shows the terminal's text on a sheet where iOS's own selection works, with
  the rows of a wrapped line joined, so a long address is copied whole. New output does not change the sheet. **Copy all** takes
  everything the terminal still holds (5,000 lines and the screen).
- **Scrolling.** A finger scrolls the output. In a program that has the whole screen it is the mouse wheel.
- **Size.** A terminal has one size. The device that is typing on it, tapping it or picking its tab sets it, so a Mac's panel is
  drawn for the phone's few columns while the phone is in use, and takes its own size back at the next key on the Mac.
- **In the background** iOS stops the app. When it returns, it reconnects and the terminal shows what it missed.

`crates/ui/src/terminal_touch.rs` has the page's side of it, `crates/app-core/src/terminal/key_row.rs` what the keys send,
and `touch_menu.rs` beside it what the menu offers.

## Connection diagnostics

Every connect, to this Mac's socket or to another computer over the network, records each address it
tried as **stages**, each with its duration and, for the one that failed, its error: *resolve* (the
name becomes addresses), *connect* (TCP, or the socket), *TLS* (the pinned certificate matches or
not), *auth* (the daemon accepts the device token, or answers 401/403), *API version* (`system.info`
answers as this app expects) and *first subscription* (the app can follow updates). It is
`ot_client::Attempt` (`connect_tcp_traced`, `connect_unix_traced`, `check_api`); no token is ever in
one, and the connector redacts it from every message too.

The offline banner names the **first failing stage of the best attempt**, the one that got furthest,
in one sentence per cause: nothing answered at the address (or on any of the N tried), the name is
unknown, did not answer in time, *reached, but its certificate changed*, *reached, but it no longer
knows this device* (revoked), *reached, but it refused the connection*, and *too old or too new for
this app*. A local daemon says only the version case this way; a refused socket stays the "starting"
story. **Copy Diagnostics** lists every address tried with its stages and durations, then the first
subscription, and nothing secret.

**Settings › Paired devices › Connection › Test connection** (shown when this app reaches another computer)
tries every address once without keeping the connection, says the verdict, and lists the same stages.

## Names and favorites

An otd has one display name, kept in the daemon (the `environment.name` setting) and shown on every
device. Until it is set, it is the host's name. `environment.get` (any device) returns it with the
host's own name; `environment.rename` (`admin` or a local client; empty or `null` goes back to the
host's name) changes it and records `Change::EnvironmentChanged`, so every connected client reloads
it at once, with no restart. A remote desktop or phone shows it in front of the connection status in
the sidebar.

A device can be renamed after pairing: `device.rename` lets a device rename itself and an `admin`
device or a local client rename any. Settings › Paired devices has a Name field for "This computer" and
one on each device row.

Favorites are per client: this device's list of environment ids (a remote daemon's id is its pinned
fingerprint) in `environment-prefs.json` beside the offline cache, so they survive a restart. The
Pin button under "This computer" stars one; the multi-environment switcher will list favorites first.

## New-device approval by code

A QR code is not the only way in. A new device can ask, show a short code, and wait for someone
who is already trusted to approve it (ADR-10, extended by plan 01a2a1cb R4).

1. On the new device choose **Request access** on the pairing screen (iOS), type the Mac's
   `host:port`, and read the 8-character code it shows (`ABCD-EFGH`). On a headless host run
   `ot pair --request --host <host:port>`: it prints the code, waits, and saves the credentials as a
   linked machine.
2. On the Mac, Settings › Paired devices shows a **Kitchen iPad wants access** card with the code and the
   start of the certificate it was shown (the new device shows the same). Pick Read-only, Standard
   or Full and press **Approve**, or **Deny**. A paired device with the `admin` scope sees the same
   card; any other device cannot see or approve requests. From a shell: `ot devices requests`,
   `ot devices approve <code> [--access read-only|standard|full]` and `ot devices deny <code>`.
3. The waiting device then receives its token once.

Limits: a code lasts 10 minutes, at most 8 requests wait, and 5 wrong codes in a minute lock
approval (and new requests) for the rest of the minute, the same window as wrong pairing secrets. The
request travels over the unauthenticated `/pair` path (`pairing.request`, `pairing.poll`); the
device has no fingerprint yet, so it accepts the certificate it is shown and the approver compares
the fingerprint on the card. Approvers follow the list with `pairing.subscribeRequests`.

## Every linked machine at once (plan 01a2a1cb, R3)

There are no user accounts (ADR-01): "account-wide" means the machines linked to the one a device
paired with. A device paired with Mac A, which is linked to Mac B, is **offered B**:

1. `machines.offers` (`read`) lists the linked machines the device has not answered for yet. Settings ›
   Devices shows them as one **Other machines** card, every box ticked, with **Connect** and **Not now**.
   A machine linked later is offered to devices that are already paired in the same way (a new card),
   and a local client (the Mac's own app) is offered nothing. A machine that gave A less than `admin`
   cannot mint tokens, so it is not offered.
2. **Connect** calls `machines.acceptOffers`. For each ticked machine A uses its own link to ask B to
   mint a token (`device.mint`, `admin`) with the **same scopes as the device's token on A**, named
   `<device> (via <A>)`, and hands the token to the device. B refuses to mint scopes the caller does
   not hold. A machine that cannot be reached stays on offer; the others are kept.
3. The device keeps each token the way it keeps its first: in `environments.json` beside `remote.json`
   (mode 0600), with the token itself in the iOS Keychain (`remote-env-<fingerprint>` items) and in
   that file elsewhere. **Not now** (`machines.declineOffers`) is remembered per device and machine
   (`machine_offers`, migration 0137), and revoking the device or unlinking the machine forgets it.

A **headless host** (no app, for example Linux) runs `ot pair --request --link --host <host:port>`. Its
own `otd` asks that machine for access (`machines.requestLink`), the command prints the 8-character
code, and any paired device with `admin` (or the Mac, `ot devices approve <code>`) approves it. The host
then lists that machine under Settings › Machines (and `ot`/`ot-mcp` there can reach it), and the
machines linked to it are offered to the devices paired with it as above. `--save-as` names the link.

## Troubleshooting

* **"Could not reach the daemon"** on the phone: it is not on the same network or tailnet, the
  address in the code is not reachable from it, or phone access is off (`ot doctor` says which;
  `ot phone-access on` turns it on).
* **"secure connection failed ... does not match the pinned fingerprint"**: the daemon's certificate
  changed (its `tls/` folder was deleted) or you are talking to something else. Pair again from the
  desktop.
* **"This phone is no longer paired"**: the device was revoked. Pair again.
* **"the pairing code is invalid or has expired"**: codes work once and for five minutes; make a new
  one. After several wrong codes pairing is locked for a minute.

## Another computer as the desktop app (Linux, Windows)

The Dioxus app (`ot-app`, ADR-22) can run on a machine that has no daemon and show a paired daemon
over the same pinned TCP+TLS connection a phone uses. It is a device like any other: with Standard or Full access it can read and
start runs, and with Full access use terminals and project actions, but it cannot pair phones, revoke other devices or change phone access.

1. On the daemon's machine, turn phone access on and make a code: `ot phone-access on`, then
   `ot pair --payload-only`.
2. On the other machine, start the app once with the code:

   ```bash
   OT_SOURCE=remote OT_PAIRING_PAYLOAD='ot-pair://...' OT_DEVICE_NAME='Linux desktop' ot-app
   ```

   The app exchanges the code (it works once, for five minutes), saves the credentials to
   `~/.openthrottle/apex/remote.json` (mode 0600; `OT_REMOTE_CREDENTIALS` moves it) and connects.
3. From then on `OT_SOURCE=remote ot-app` is enough. The app refuses a credentials file that other
   users can read (`chmod 600` it), and says so if the file is missing or the code was refused. If the
   device is revoked on the daemon, the app shows "no longer paired": pair it again with a new code.

The device token is in that file in plain text, protected by its permissions only, so keep it out of
backups and shared folders. A pairing code in an environment variable is visible to other processes
of your user until it is spent; use it soon after `ot pair`. Remove the file or run
`ot devices revoke <id>` on the daemon to cut the machine off.

### Switching at run time (plan 01a2a1cb, R15)

An installed desktop app does not need `OT_SOURCE` to change computers. Settings › Paired devices › Which
computer has **Use another computer**: it opens the pairing screen (a pairing URL, QR code or, with
Request access, an R4 code), saves the credentials, writes `"source": "remote"` into the same
`remote.json` and restarts the app on that computer. In remote mode **Use this Mac** writes
`"source": "daemon"` and restarts on this Mac's own otd; the pairing stays in the file, so switching
back to the other computer needs no new code.

- Leaving this Mac asks whether to stop its otd (`ot daemon stop`). The login item is never removed;
  it is only not started again while the app is in remote mode.
- `OT_SOURCE` in the environment still wins over the saved choice, and the buttons are disabled while it is set.
- The choice is `default_source(built, saved)` in `crates/app-core/src/source.rs`: a saved `remote`
  always applies; a saved `daemon` only in a binary built with the daemon source (`OT_APP_SOURCE=daemon`).
  A remote-built binary (Linux, Windows, iOS) has no "this Mac" and ignores a saved `daemon`.
- iOS is always remote and shows no switch.

## SSH hosts (plan 01a2a1cb, R9)

A computer you can `ssh` into can be linked without a pairing code, a router port or Tailscale: its
`otd` is installed and started over SSH, and the connection to it is a forward through that same SSH
session. The host appears under Settings › Machines like any linked machine, with the route **SSH**.
Settings › Machines › **Add SSH host** is the front end: a Host field offering the aliases in `~/.ssh/config` (`machines.sshAliases`) or `user@host[:port]`, **Test connection** (each step with ✓ or ✗ and why it failed), **Sign in…** (opens `machines.sshLogin`'s terminal in the app's terminal panel, then test again) and **Add host**. A host's row has **Reconnect** (checks the host again; the forward is reopened on use) and **Remove** (revokes the token, forgets the machine; the installed `otd` stays).

- **It is your `ssh`.** The system `ssh` runs with your `~/.ssh/config`, so aliases, keys, agents,
  `ProxyJump` and `Match` rules apply. Give the host as an alias or `user@host[:port]`. A name that
  could be read as an option (a leading `-`) or holds a space or shell character is refused.
- **First connection, in a terminal.** `machines.sshLogin {target}` (local clients only) opens a
  terminal the app shows, running `ssh` with `ControlMaster=auto`, `ControlPersist=10m` and
  `ControlPath=~/.openthrottle/apex/ssh/%C`. A password, a key's passphrase, a host-key question or a
  one-time code is typed there. Nothing is stored: not the password, not the passphrase. The terminal
  ends and the master stays up for ten minutes behind it.
- **Later connections** reuse the master in batch mode, which can never ask anything. When the master
  is gone and the host needs a prompt, the error says to sign in again. The socket folder is made
  `0700` (and set to it if it was left looser); override it with `OT_SSH_DIR`, the `ssh` binary with
  `OT_SSH_BIN`.
- **`machines.testSsh {target}`** changes nothing: it reports each stage (Sign-in, Platform,
  OpenThrottle) with its detail, and `needsLogin` when the host wants a sign-in first. Local clients
  and devices with `admin`.
- **`machines.addSsh {target, name?}`** (the same callers):
  1. runs `~/.openthrottle/bin/otd --version` and `ot --version` on the host;
  2. when either is missing or not this daemon's version, reads `uname -sm` (macOS and Linux, each
     on arm64 or x86_64; anything else is refused with that sentence) and installs the matching release
     build into `~/.openthrottle/bin/`. That is the archive every release publishes,
     `ot-cli-<version>-<os>-<arch>.tar.gz` with `<arch>` `arm64` or `x86_64`; of the `otd`, `ot` and
     `ot-mcp` in it, only the first two are installed. The release's `SHA256SUMS` is read first. When it
     does not list the host's archive, the error says that this version has no build for that system,
     and nothing is downloaded: releases have macOS archives (Apple silicon and Intel) and no Linux
     ones yet, and a Linux host works from the first version that publishes one. A version with no
     `SHA256SUMS` (a `-dev` build) has no published release, and the error says that. The archive is
     fetched **here**, checked against its line before a byte is sent, and unpacked on the host into a
     scratch folder first. A checksum that does not match refuses with both sums and installs nothing. A running
     `otd` of the old version is stopped before the files are replaced. Release files come from
     `https://github.com/openthrottle/apex/releases/download/v<version>/`, or `OT_SSH_RELEASE_URL`
     (an `https://` base or a folder); plain `http://` is never used;
  3. starts it with `ot daemon start` (detached, kept running, no TCP at start);
  4. runs `ot pair --local-token --name <this machine> --scopes read,operate,terminal,admin` there.
     Being able to SSH in is being that user, so no code is asked. The command makes a device token
     directly and prints it with the certificate fingerprint and port as one JSON object. Local
     only. If the host's `otd` is not listening yet, it turns on a listener on **`127.0.0.1:7422`
     only**, saved in that host's phone-access setting, so nothing is exposed to its network;
  5. reaches that `otd` through a `-L 127.0.0.1:<free port>:127.0.0.1:7422` forward, pinned and with the
     token, before recording anything. The host's own name (`environment.get`) is the machine's name
     unless one is given;
  6. records a linked machine whose address is `ssh://user@host:port?remote=7422`.
- **The route.** `ssh://` addresses are the `ssh` route kind (`EndpointKind::Ssh`), after `lan`,
  `tailscale`, `vpn` and `public` in the connector's order. The connector opens or reuses the forward
  over the host's master, then connects through it exactly as through any other route (pinned TLS,
  token, API check); its stage record leads with the forward. It races and fails back with the rest
  (a machine paired by address list can hold an `ssh://` address beside LAN ones). The forward is
  remembered for this process and probed before reuse.
- **The refresh keeps it.** A linked machine's own daemon cannot advertise an SSH route, and on its
  loopback listener it advertises only `127.0.0.1`. When the addresses a machine reports are saved
  (`machines.seen`), its `ssh://` address is kept and loopback addresses are dropped.
- **Access.** `machines.addSsh`, `machines.testSsh` and `machines.sshLogin` are `admin` for devices
  and denied to agents; `machines.sshLogin` also needs a local client.
- **Not part of this.** Nothing but `otd` and `ot` is installed on the host; no Node. No password is
  ever written by this code: the only secret is the device token, kept like any linked machine's.

## Linked machines (plan 01a2a1cb, R11)

A linked machine is another `otd` this one is a paired device of. The local daemon owns the links:
rows in the `machines` table (name, certificate fingerprint, addresses, this daemon's device id there,
the scopes the other side gave) and, for each, the device token in the secret store (the macOS Keychain;
where the platform has none, a 0600 file under `machine-tokens/` beside the database).

- **Link** in Settings › Machines: paste the pairing code another machine shows (`machines.link`), or
  give its address and read the short code out there (`machines.requestLink`, approved as in R4;
  `machines.pending` shows the wait, `machines.cancelLink` stops it).
- `machines.list` (`read`) names each machine, its first route's kind, scopes and last use.
  `machines.rename`, `machines.link`, `machines.requestLink`, `machines.unlink` need `admin` or a local
  client. Agents get `list`; `machines.credentials` and `machines.seen`, which `ot-mcp` uses to connect, are
  for local clients and the launch tier and above, never a device.
- **Messaging after start:** `delegate_chat` to a machine records the child on the parent
  (`remote_chat_children`, migration 0136: parent chat, machine, the child's id there, its title), so the
  parent lists it after a restart: `chat.remoteChildren` (agents may read it) and `get_chat`'s
  `remoteChildren`. `send_chat_message`, `wait_for_chat`, `get_events` and `get_chat` take a `machine` (or a
  `?machine=<name>` link) and go through that machine's connection. An agent that is in a chat may not
  reach a chat there that allows more than its own chat does; a read-only agent has no credentials for a
  machine at all, so it cannot message one. Approvals stay on the child's machine. A remote
  child opens in place in the app when that machine is one of its connected environments (below); otherwise
  through the "thread is elsewhere" screen.
- **Unlink** revokes this daemon's own device on the other machine first (`device.revoke`), then forgets it.
  When the other side is offline it is forgotten anyway and the UI says to revoke the token there.
- `ot_client::machines` (`list`, `load`, `connect`) is backed by those RPCs and the R7 connector; it
  tells the daemon the addresses the machine now advertises.
- **Old files:** any `~/.openthrottle/apex/machines/<name>.json` (or `$OT_MACHINES_DIR`) is imported when
  the machines are listed or a credential is asked for, and then deleted. Its scopes are shown as "Not
  known". `ot pair --request` still saves such a file, which the daemon then imports.

## One window over several environments (plan 01a2a1cb, R12)

A paired app (a phone, a tablet or a remote desktop) holds one connection per environment: the daemon it
paired with, plus each machine it accepted a token for under "Other machines" (`environments.json`).
Each has its own connector, so its own routes (R7), stages (R8) and backoff: one machine being down never
holds another up.

- **Sidebar.** The threads that need you or are working on every environment are listed together, each
  from another environment labelled with that environment's name. The switcher over the sidebar lists
  All and each environment (favorites first, a star pins one) with a dot for whether it answers; choosing
  one lists only its threads.
- **Routing.** Thread ids are the daemon's own (UUIDv7, unique across machines), so nothing is renamed on
  the wire. The driver remembers which environment listed each thread and sends every call that names it
  (open, stream, send, settle, files, …: `Effect::chat_id`) over that environment's connection. Calls
  that name no thread go to the app's own daemon.
- **Offline.** An environment that does not answer keeps its last threads, greyed out and marked
  "Offline"; the tooltip and the switcher give the R8 reason ("Can't reach Studio: nothing answered…").
  The others are untouched.
- **`?machine=<name>` links** to a connected environment open in place; one that is not connected still
  shows "This thread is on <name>".
- A token accepted while the app runs is used from the next start. The Mac's own app does not connect to
  its daemon's linked machines this way yet; only a paired client does. Projects of other environments
  are not merged into the sidebar; calls not about a thread (plans, settings) stay on the primary.

### Load-balanced new threads (plan 01a2a1cb, R12)

When the repository a new thread starts in is also held by a linked environment (matched by remote
URL, else by name when neither has one), the new thread page shows **Runs on**: Auto, this computer
and each such environment, favorites first. An environment that does not answer cannot be picked.
The thread is created on the chosen environment's **primary checkout** of that repository (a new
worktree is made of that environment's own repository), over that environment's connection, and shows
in the sidebar under its name.

**Auto** picks, among the environments that answer and have a weight above 0, the highest
`weight × 1 / (1 + running turns)`; a tie goes to this computer. Running turns are the `running`
threads each environment already lists to the sidebar, so no extra call is made.

**Weights** are 0 to 100 (0 = never, 50 by default), per repository per environment, in the primary
daemon's settings (`project.hostWeights`, repository scope, keyed `self` for that daemon and by
certificate fingerprint for a linked machine). They are edited in the **Hosts** card on the
repository's Agent setup tab; a paired device needs `admin` to write them.

A send with an attached image stays on this computer (the upload lives there), and a plan or task
subject, which names this computer's own data, is dropped for a thread started elsewhere.

## Continue on another machine (plan 01a2a1cb, R13)

An **idle** thread moves to a linked machine (R11) with `chat.continueOn {chatId, machine}` (`operate`;
agents may not call it). A thread with a turn running or queued is refused: stop it or wait for it to
end. The thread must work in one repository or one folder; a thread over several repositories is refused
with that reason.

**What is packed** (all on the source, in `<data folder>/continue/`, removed when the move ends):

- *A thread in a repository* (its remote is registered): a `git bundle` of its commits since the
  merge-base with its base branch (against `origin/<base>` first, since that is what the other machine
  can fetch), and a binary patch of its staged, unstaged and untracked changes, gitignored files left
  out. The patch is made in a temporary index, so the thread's own index is never touched. On the other
  machine the changes arrive staged: `git diff <base>` there is the same as here.
- *A thread in a folder that belongs to no project* (a repository with no remote, or a plain folder): a
  tar of the folder, with `.git` kept for a repository and gitignored files left out. Over **500 MB**
  (the pack, counted in the folder's own size before any byte is read) it is refused with the folder's
  size.
- *A thread with no folder*: its history alone.
- Always: the thread's settled turns and their events. Attachments, plan subjects, agent accounts and job
  ids stay behind, and no Keychain value, MCP token or tracker key is ever read.

**How it travels.** One stream (history, bundle, patch, tar, with a SHA-256) is sent in chunks of at most
4 MiB over the link: `chat.receiveBegin`, `chat.receiveChunk`, `chat.receiveFinish`, and
`chat.receiveCancel` when something fails (all `operate` for a device; none for an agent). The target
checks at `receiveBegin`, before any byte is sent: the pack is within 500 MB, the driver exists there,
the repository is found by its remote URL (else "clone it here first"), the merge-base commit is there
(after one `git fetch origin`), and there is room on disk (three times the pack).

**What the target makes.** A worktree of its own checkout of the repository on the same branch name (taken:
`continued/<name>`), the bundle fetched into it, the patch applied, and a new thread with the copied turns
and events and a `from` marker (`chat.continuation`). A folder goes to
`<worktrees>/continued/<name>-<id>` and is registered as its own local-only repository. The thread's first
turn there begins a new driver session seeded exactly as a fork through the handoff is
(`ForkedWithHistory`, `crates/chat/src/handoff.rs`), so it works on every driver. The repository's own
`worktree.json` setup commands are not run.

**The source changes only once the target confirms.** Then, in one transaction that re-checks that no turn
started, the thread gets a `to` marker (`chat_continuations`, migration `0138`): it is read-only
("continued on <environment>", `chat.send` is refused) and `chat.continueOn` returns the new thread's id
and its link (`openthrottle://chat/<id>?machine=<name>`). Its worktree is kept. Any failure on either
side (repository missing, driver missing, no space, a patch that does not apply, the connection) undoes
what the target made and leaves the source thread writable and unchanged, with the reason in the error.

Not built yet: the app's "Continue on…" menu and the read-only banner (this is the back end), and a
thread over several repositories.

## Continue on another machine: the app

An idle thread's More menu and ⌘K offer "Continue on another machine…" only while the thread has
no running or queued turn, is not archived, and the daemon has a linked machine (`machines.list`,
read when the thread opens). It opens a picker that asks the daemon (`chat.continueTargets`): each
linked machine is asked whether it answers and (`chat.receiveCheck`) has the thread's driver and a
checkout of its repository. A machine that cannot take the thread is listed with the reason and
cannot be picked; favorites sort first. Picking one shows the progress ("Sending this thread
to …") and, on success, opens the new thread; a failure stays in the dialog with the daemon's
words and the thread untouched. The moved thread shows "Continued on <environment>" with an Open
the new thread link in place of its composer, and keeps its worktree.

## Port forwarding to the client's machine (plan 01a2a1cb, R14)

A remote desktop app (a paired client on another computer) can make a port of the host reachable
on its own machine, for a browser or `curl` outside the app. A forward is a loopback listener on
the client (the same port number when it is free, otherwise the next free one, which the list
shows) that sends each connection through the preview tunnel (`/tunnel`, `ot_client::open_port_forward`):
otd proxies it as HTTP to `127.0.0.1:<port>` with `Host: localhost:<port>`. It stays up until it
is stopped or the app quits, and a forward survives a reconnect to the daemon.

- **Where:** a thread's Running dev servers each have **Forward port** (then the local address
  and **Stop forward**), and Settings › Paired devices › **Ports** has **Forward a port…** with a port
  field and, for each active forward, its local URL with Copy and Stop.
- **What a device may forward** (the scopes of R5, checked by otd when the forward is opened, so a
  refusal is shown at once): a dev server the thread's running terminals printed needs `operate`
  (Standard); any other loopback port needs `terminal`. A device with neither is told which access
  it needs and nothing is listened on. The `x-ot-tunnel-forward` header carries the thread's id (or
  `any`) in place of a browser tab.
- **iOS:** forwards work only while the app is open (iOS ends the listener in the background); the
  Ports list says so. Nothing keeps the app alive.
- **HTTP only:** the tunnel speaks HTTP/1.1 (WebSocket upgrades included), as the Browser pane's
  tunnel does; a raw TCP service is not forwarded.
