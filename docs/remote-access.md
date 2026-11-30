# Reaching the daemon from your phone

`otd` serves your phone over TCP inside TLS (ADR-10, ADR-15). There is no relay, no account and no
open router port: the phone connects to your Mac over your **local network** or over **Tailscale**
(or any other private network). The daemon is **off the network by default**; you turn it on, and you
pair each phone once.

## How it is secured

| Piece | What it does |
| --- | --- |
| Self-signed certificate | `otd` makes one the first time TCP is enabled and keeps it in `~/.openthrottle/apex/tls/` (`cert.pem`, and `key.pem` readable by you only). Delete the folder to get a new one; every phone then has to pair again. |
| Pinning | There is no certificate authority. The pairing QR code carries the certificate's SHA-256 fingerprint; the phone connects to that certificate and no other, and still checks that the server holds its private key. A different certificate fails the TLS handshake. |
| Pairing code | `pairing.begin` makes 32 random bytes shown as a QR code and as text. It works **once**, for **five minutes**, and only the desktop (a local client) can ask for one. The daemon keeps only its hash, in memory: a restart forgets every outstanding code. Five wrong codes in a minute lock pairing out for the rest of that minute and drop every outstanding code. |
| Device token | Exchanging the code returns a token, `<device id>.<64 hex digits>`, shown once. The phone keeps it in the iOS Keychain. The daemon stores only the SHA-256 of the secret half (in the `devices` table) and compares in constant time. A token authenticates only the device named in it. |
| Every TCP connection | The WebSocket upgrade must carry `Authorization: Bearer <token>`, checked against the `devices` table each time. The only exception is the pairing path `/pair`, which can call `pairing.complete` and nothing else. |
| Revoking | `ot devices revoke`, or Revoke in Settings, deletes the device: its token stops working at once, and its open connections are closed. A phone can revoke only itself, and cannot start a pairing or stop the daemon. |
| Local clients | The CLI, the Mac app and `ot-mcp` use the Unix socket, mode `0600`, so only your user can connect. `otd` creates its data folder `0700`. `ot doctor` reports a socket that is open to others. |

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

Do not forward port 7420 on your router. The certificate and tokens make a stolen link useless
without the phone's token, but a daemon that drives coding agents on your machine should not be on
the public internet at all.

## Pair a phone

1. On the Mac, make sure phone access is on (above), open **Settings** in the app and choose
   **Pair a phone**, or run `ot pair`. Both show a QR code and the same text.
2. On the iPhone, open OpenThrottle. Choose **Scan QR code** (or paste the text) and tap **Pair**.
3. The code disappears from the Mac and the phone is listed under **Paired devices**.

`ot devices list` and `ot devices revoke <id>` do the same from a terminal.

The code is only as good as the addresses in it. `otd` puts the bind address there, or, if it is
`0.0.0.0`, the Mac's main LAN address. To list others (a Tailscale address, a `.local` name), say so,
in Settings under **Tell phones to use** or with `--advertise`; the phone tries them in order:

```bash
ot phone-access on --advertise 192.168.1.20:7420,100.101.102.103:7420
```

## At home

Put the phone on the same Wi-Fi as the Mac. iOS asks once for permission to find devices on the local
network: allow it. If the Mac has a firewall, allow incoming connections for `otd`.

## Away from home: Tailscale

[Tailscale](https://tailscale.com) gives the Mac and the phone a private network that works through
any router, with nothing opened to the internet.

1. Install Tailscale on the Mac and on the iPhone, and sign in to the same tailnet on both.
2. Find the Mac's Tailscale address (`tailscale ip -4`, or its MagicDNS name such as
   `my-mac.tailnet-name.ts.net`).
3. Listen on it (or on `0.0.0.0`) and advertise it:

   ```bash
   ot phone-access on --bind 0.0.0.0:7420 \
       --advertise 192.168.1.20:7420,my-mac.tailnet-name.ts.net:7420
   ```

4. Pair as above. The code now lists both addresses, so the phone uses the LAN at home and Tailscale
   anywhere else, with no change.
5. Leave Tailscale connected on the phone. Tailscale ACLs can limit which devices reach port 7420.

The certificate is pinned by fingerprint, not by name, so a MagicDNS name or an IP works the same.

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
over the same pinned TCP+TLS connection a phone uses. It is a device like any other: it can read and
start runs, but it cannot pair phones, revoke other devices or change phone access.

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
