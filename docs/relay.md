# The webhook relay

How `ot-relay` holds webhooks for otd (plan `01a2a1b8`, decisions W1 to W6; it amends ADR-15 for
webhook ingress only). The same Worker also carries the remote-access splice
([remote-access.md](remote-access.md)); this page is the webhook mailbox.

## What it does

otd never listens on a public port. A sender `POST`s to `https://<relay>/h/<token>`; the relay seals
the request (method, headers, body, time) to an X25519 public key otd registered and keeps it for 24
hours. otd long-polls for deliveries, writes each durably and acknowledges it. The relay holds no
secret: it never checks an HMAC, renders a prompt or sees an automation, and a compromised one can delay or
drop a delivery but not read or forge one.

A token is `<account>.<48 hex digits>`; the account in front is how the Worker finds the account's
Durable Object without an index. The relay stores only `sha256(token)`.

## Where the code is

| Piece | Where | Runs in the gate |
| --- | --- | --- |
| Wire types, signed requests, sealed box, all the decisions (caps, expiry, revoke, ack) behind a `Store` trait | `crates/webhook-wire` (`ot-webhook-wire`) | yes: `cargo nextest run --workspace` |
| The Worker: HTTP to `Request`, a `Store` over Durable Object SQLite, the long-poll loop, the alarm | `applications/relay/src/hooks.rs` | no |

**How the native gate stays green without the wasm target or Node** (W3): `applications/relay` is
its own workspace (`exclude` in the root `Cargo.toml`), so `cargo xtask ci` never builds it, and every
decision lives in `ot-webhook-wire`, which is plain native Rust tested through `MemoryStore`. The Worker is
glue. To check it compile-wise: `rustup target add wasm32-unknown-unknown`, then
`cd applications/relay && cargo check --target wasm32-unknown-unknown`.

**Storage: Durable Objects (SQLite-backed), one per account, not D1.** A mailbox is a per-account queue
with exactly-once ordering, a rate counter per token and an hourly alarm. A Durable Object serializes all
of that without a lock or a transaction, the cap checks are exact, and the long poll sleeps inside the
object. D1 would need a global token index (which the `<account>.<secret>` token avoids), a poll loop
against a shared database and a cron for expiry. The splice already uses Durable Objects.

## Endpoints

Public: `POST /h/<token>`: 202 stored; 404 unknown, malformed or revoked token; 413 body over 1 MiB; 429
over 60 a minute for that token; 503 mailbox full (500 unacknowledged). A 413 and a 429 are still
recorded as metadata (method and headers, no body) so otd can show them as `tooLarge` and `rateLimited`.

otd, every request signed with the account's Ed25519 key (headers `x-ot-key`, `x-ot-timestamp`,
`x-ot-signature`; the message is the label, method, path with query, timestamp and body hash; 300 s
window; every endpoint is idempotent so a replay inside it changes nothing):

| Request | Does |
| --- | --- |
| `PUT /v1/account` `{"sealKey": "<x25519 hex>"}` | register; the account is the hash of the signing key. A second key for the same account is refused (409) |
| `DELETE /v1/account` | forget the account |
| `PUT /v1/tokens/<sha256>` | accept a token (512 at most) |
| `DELETE /v1/tokens/<sha256>` | revoke it at once and drop what it had queued |
| `GET /v1/deliveries?wait=<s>` | every unacknowledged delivery, oldest first (100 at most); with none, waits up to 25 s |
| `DELETE /v1/deliveries/<id>` | acknowledge: the delivery is deleted |

A pull reports `expiredTotal`: deliveries that reached 24 hours before otd ever pulled them. It only
grows, so otd shows a gap notice when it rises past the last value it saw. `droppedTotal` counts
requests that could not be recorded at all.

An account otd has not signed a request for in 30 days is forgotten with its tokens (hourly alarm). A
reinstalled or new otd registers a new account and gets new URLs (W5).

## Checking it locally

The real Worker runs on this machine under `cf dev`, with local Durable Objects and nothing created at
Cloudflare. It needs the wasm target and `npm ci` (see *Deploying*; no account).

```bash
cd applications/relay
npx cf dev --port 8799
```

Point an **isolated** otd at it, with its own data folder **and its own Keychain**. A data folder of its
own already gives it a relay account of its own (see *otd's client*); the Keychain keeps the test's items
out of yours. A temporary `HOME` does that and keeps them across restarts (`--secrets memory` does not, so
every restart would be a new account). `HOME` also decides which data folder is the default one.

```bash
export HOME=/tmp/ot-relay-e2e/home          # in this shell only
mkdir -p $HOME/Library/Preferences $HOME/Library/Keychains
security create-keychain -p e2e e2e.keychain && security default-keychain -s e2e.keychain
security list-keychains -s e2e.keychain && security unlock-keychain -p e2e e2e.keychain
security set-keychain-settings e2e.keychain  # no auto-lock
target.noindex/debug/otd --db /tmp/ot-relay-e2e/data/otd.db --socket /tmp/ot-relay-e2e/data/otd.sock \
  --sign-in off --textgen off --forge fake --scripted-driver
```

After rebuilding otd, make the Keychain again (`security delete-keychain e2e.keychain` first): a new
binary reading old items asks for permission in a dialog.

Over the socket (JSON-RPC on a WebSocket): `webhookRelay.set` with
`{"update":{"url":"http://127.0.0.1:8799"}}` (`http` is accepted for loopback only), then
`repository.addFolder` for a scratch git repository and `automation.createWebhook` with driver
`scripted`. Outcomes come from `automation.deliveries`, runs from `automation.runs`. `connected`
turns true only after the first long poll returns, up to 25 s after connecting.

Sign a `generic` request (`github` signs the body alone, into `X-Hub-Signature-256`, with an
`X-GitHub-Delivery` id):

```bash
body='{"title":"hello"}'; ts=$(date +%s)
sig=$(printf '%s.%s' "$ts" "$body" | openssl dgst -sha256 -hmac "$SECRET" | awk '{print $NF}')
curl -i "$URL" -H "x-ot-timestamp: $ts" -H "x-ot-signature: sha256=$sig" -d "$body"
```

| Send | The sender gets | Outcome in `automation.deliveries` |
| --- | --- | --- |
| A signed request | 202 | `accepted`, one run |
| The same request again (same `X-GitHub-Delivery` for `github`) | 202 | `duplicate` |
| Wrong secret; a timestamp over 300 s old; a body that is not JSON | 202 | `badSignature`; `staleTimestamp`; `invalidJson` |
| An event a condition does not match | 202 | `filtered` |
| A burst inside `coalesceWindowSecs`; past `ratePerMinute` | 202 | `coalesced`; `rateLimited` |
| Two at once while otd is stopped, then start it | 202 | `accepted`, `overlapping` |
| A body over 1 MiB | 413 | `tooLarge`, no body kept |
| Over 60 a minute to one URL | 429 | `rateLimited` |
| Over 500 unacknowledged (otd stopped, 9 URLs) | 503 | none; `webhookRelay.get` shows the dropped count |
| The old URL after `automation.rotateWebhookToken` | 404 | none |
| The old secret after `automation.rotateWebhookSecret` | 202 | `badSignature` |

The 24-hour expiry and the 30-day account sweep are not reachable this way; `ot-webhook-wire`'s
tests cover them.

## Deploying (the user's step, never a loop's)

You need a Cloudflare account with Workers and Durable Objects (the Free plan runs SQLite-backed
objects), Node 22.19 or newer, and the wasm target. Everything else is pinned inside
`applications/relay`.

```bash
rustup target add wasm32-unknown-unknown      # once
cd applications/relay
npm ci                                        # cf and its bundler, at the locked versions
npx cf deploy --dry-run                       # builds and checks; uploads nothing, needs no sign-in
npx cf auth login                             # once; cf does not reuse a Wrangler login
npx cf deploy
npm run smoke -- https://<the Worker's host>  # 14 checks with throwaway keys; exits 1 if any fails
```

- The first build also installs `worker-build` into `.tools/`, so it takes longer than the next ones.
- With more than one Cloudflare account, set `CLOUDFLARE_ACCOUNT_ID` for the deploy.
- With no domain in `cloudflare.config.ts`, the Worker is served at
  `https://openthrottle-relay.<your subdomain>.workers.dev`.
- Then put that URL (or your own route) in otd's webhook relay setting. OpenThrottle's own instance,
  `https://openthrottle-relay.openthrottle.workers.dev`, is the default (`DEFAULT_URL`). The remote-access
  setting takes the same host as
  `wss://` ([release.md](release.md#deploying-the-relay)).

First deployed on 2026-12-30, when all 14 smoke checks passed against the deployed Worker.

**Trying it locally.** `npx cf dev --port 8787` runs the real Worker with local Durable Objects and
creates nothing at Cloudflare; `npm run smoke -- http://localhost:8787` checks it.

**Rolling back.** `npx cf workers versions list --worker openthrottle-relay` lists the versions. Send all
traffic to an earlier one with:

```bash
npx cf workers deployments create --worker openthrottle-relay --strategy percentage \
  --versions '[{"version_id":"<the version id>","percentage":100}]'
```

**How it is built.** `cloudflare.config.ts` names the Worker, its two Durable Object bindings and, under
`exports`, each class with its storage (this replaces Wrangler's migrations). `cf` has no bundler of its
own: it calls the Wrangler in `node_modules`, which reads `wrangler.config.ts` and runs `worker-build`.
So Wrangler is a dependency, but nobody runs it directly. `cf migrate` refuses Rust Workers, which is why both
files are written by hand.

**Upgrading the tools.** Two pairs move together, and a dry run and the smoke check prove each:

- `worker` in `Cargo.toml` (then `cargo update -p worker`) and `worker-build` in `wrangler.config.ts`.
  `worker-build` refuses a `worker` older than it supports.
- `cf` and `wrangler`: `npm i -D -E cf@<version> wrangler@<version>`. `wrangler.config.ts` is a format
  Cloudflare still calls experimental, so read the changelog first.

If a `cf` release breaks the deploy and pinning does not help, the fallback is Wrangler alone: restore
`applications/relay/wrangler.toml` from before plan 01a2c534, with the build command from
`wrangler.config.ts`, and run `npx wrangler deploy`.

Nothing in the repository deploys the Worker and nothing here creates a Cloudflare resource.

## otd's client (`crates/service/src/webhook_relay.rs`)

otd registers when the first webhook automation is made: an Ed25519 seed and an X25519 secret in the Keychain (`webhook-relay/sign-seed`,
`webhook-relay/seal-secret`; a platform with no secret store refuses, no file fallback). It keeps one
`GET /v1/deliveries?wait=25` going with backoff from 1 s to 60 s, opens each sealed request, writes it to
`webhook_inbox` (keyed by relay URL, account and the relay's delivery id, so a repeat inserts nothing) and
only then sends `DELETE /v1/deliveries/<id>`. A lost acknowledgement means the relay returns the delivery
again and the inbox ignores it. A handled row is deleted 7 days after it was handled, by otd's hourly sweep
(`command_cleanup.rs`), well past the 24 hours the relay keeps a delivery; a row not yet handled stays. The relay URL is `webhook-relay.json` beside the database, set over
`webhookRelay.set`; empty is `DEFAULT_URL`, the relay OpenThrottle runs.

**One account per data folder.** The Keychain belongs to the user, so two otds with different `--db` folders
read the same items. The default data folder (`~/.openthrottle/apex`) uses the names above. Any other folder
puts `folder/<hash of its real path>/` in front of them, and of its automations' tokens and secrets, so a
second otd never pulls the first one's deliveries, even on a copy of its data folder. Moving a folder that
is not the default one therefore makes a new account, as losing the keys does. So did the update that
introduced this: an otd run with `--db` elsewhere got a new account once, and its senders are flagged.
The remote-access relay key follows the same rule ([remote-access.md](remote-access.md)).

With no webhook automation otd does not contact the relay at all: it registers when the first one is made,
and stops polling once the last one is deleted and its token revoked (`webhookRelay.get` says `idle`). A
disabled webhook automation still counts, since its deliveries are recorded as refused.

A `generic` delivery whose automation reads no dedupe key from it is keyed by what it signed
(timestamp and body), so a replay inside the 300 s window is a `duplicate`. A dedupe key taken from a
header, `X-GitHub-Delivery` included, is not covered by the signature: a replay with that header
changed is a new delivery.

The first registration keeps the tokens and secrets of automations made before the relay was ever
reached. After that, a new account is made when the keys are missing, the relay answers 401 "no account" (it forgot otd after 30
days) or the relay URL changed. Then every live webhook automation gets a new token and HMAC secret (kept in
the Keychain as `webhook/<automation>/token` and `/secret`, so Settings can show them), is flagged
`sender_update_needed` and listed in `webhookRelay.get` until `webhookRelay.dismiss` clears it. The old
account's URLs cannot be revoked without its key; its mailbox expires after 30 days.
