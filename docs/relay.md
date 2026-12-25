# The webhook relay

How `ot-relay` holds webhooks for otd (plan `01a2a1b8`, decisions W1 to W6; it amends ADR-15 for
webhook ingress only). The same Worker also carries the remote-access splice
([remote-access.md](remote-access.md)); this page is the webhook mailbox.

## What it does

otd never listens on a public port. A sender `POST`s to `https://<relay>/h/<token>`; the relay seals
the request (method, headers, body, time) to an X25519 public key otd registered and keeps it for 24
hours. otd long-polls for deliveries, writes each durably and acknowledges it. The relay holds no
secret: it never checks an HMAC, renders a prompt or sees a schedule, and a compromised one can delay or
drop a delivery but not read or forge one.

A token is `<account>.<48 hex digits>`; the account in front is how the Worker finds the account's
Durable Object without an index. The relay stores only `sha256(token)`.

## Where the code is

| Piece | Where | Runs in the gate |
| --- | --- | --- |
| Wire types, signed requests, sealed box, all the decisions (caps, expiry, revoke, ack) behind a `Store` trait | `crates/webhook-wire` (`ot-webhook-wire`) | yes: `cargo nextest run --workspace` |
| The Worker: HTTP to `Request`, a `Store` over Durable Object SQLite, the long-poll loop, the alarm | `applications/relay/src/hooks.rs` | no |

**How the native gate stays green without the wasm target or wrangler** (W3): `applications/relay` is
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

The real Worker runs on this machine under `wrangler dev`, with local Durable Objects and nothing
created at Cloudflare. It needs the wasm target and `wrangler` (steps 1 and 2 below, no account).

```bash
cd applications/relay
npx wrangler dev --ip 127.0.0.1 --port 8799 --persist-to /tmp/ot-relay-e2e/state
```

Point an **isolated** otd at it, with its own data folder **and its own Keychain**. The relay keys
are Keychain items with fixed names, so a second otd on the same Keychain is the same relay account:
it pulls the other's deliveries, acknowledges them and drops them as "schedule is gone". A temporary
`HOME` gives it a Keychain of its own and keeps them across restarts (`--secrets memory` does not, so
every restart would be a new account). Make sure no earlier test otd is still running.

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
`repository.addFolder` for a scratch git repository and `scheduling.createWebhook` with driver
`scripted`. Outcomes come from `scheduling.deliveries`, runs from `scheduling.runs`. `connected`
turns true only after the first long poll returns, up to 25 s after connecting.

Sign a `generic` request (`github` signs the body alone, into `X-Hub-Signature-256`, with an
`X-GitHub-Delivery` id):

```bash
body='{"title":"hello"}'; ts=$(date +%s)
sig=$(printf '%s.%s' "$ts" "$body" | openssl dgst -sha256 -hmac "$SECRET" | awk '{print $NF}')
curl -i "$URL" -H "x-ot-timestamp: $ts" -H "x-ot-signature: sha256=$sig" -d "$body"
```

| Send | The sender gets | Outcome in `scheduling.deliveries` |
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
| The old URL after `scheduling.rotateWebhookToken` | 404 | none |
| The old secret after `scheduling.rotateWebhookSecret` | 202 | `badSignature` |

The 24-hour expiry and the 30-day account sweep are not reachable this way; `ot-webhook-wire`'s
tests cover them.

## Deploying (the user's step, never a loop's)

1. `cd applications/relay` and have a Cloudflare account with Workers and Durable Objects (the Free
   plan runs SQLite-backed objects).
2. `rustup target add wasm32-unknown-unknown` and `npm i -g wrangler` (or use `npx wrangler`).
3. `wrangler login`, then `wrangler deploy`. The `[build]` step runs `worker-build --release`; the
   migrations in `wrangler.toml` create the `Account` and `Mailbox` classes.
4. Put the Worker's URL (or your own route) in otd's webhook relay setting; the default URL constant is
   filled in once OpenThrottle's own instance is deployed.
5. Smoke test with a webhook schedule and the signed request under *Checking it locally*.

Nothing in the repository deploys the Worker and nothing here creates a Cloudflare resource.

## otd's client (`crates/service/src/webhook_relay.rs`)

otd registers on first use: an Ed25519 seed and an X25519 secret in the Keychain (`webhook-relay/sign-seed`,
`webhook-relay/seal-secret`; a platform with no secret store refuses, no file fallback). It keeps one
`GET /v1/deliveries?wait=25` going with backoff from 1 s to 60 s, opens each sealed request, writes it to
`webhook_inbox` (keyed by relay URL, account and the relay's delivery id, so a repeat inserts nothing) and
only then sends `DELETE /v1/deliveries/<id>`. A lost acknowledgement means the relay returns the delivery
again and the inbox ignores it. The relay URL is `webhook-relay.json` beside the database, set over
`webhookRelay.set`; `DEFAULT_URL` is a `.invalid` placeholder until OpenThrottle's instance is deployed,
and while it is the placeholder otd opens no connection.

A `generic` delivery whose schedule reads no dedupe key from it is keyed by what it signed
(timestamp and body), so a replay inside the 300 s window is a `duplicate`. A dedupe key taken from a
header, `X-GitHub-Delivery` included, is not covered by the signature: a replay with that header
changed is a new delivery.

The first registration keeps the tokens and secrets of schedules made before the relay was ever
reached. After that, a new account is made when the keys are missing, the relay answers 401 "no account" (it forgot otd after 30
days) or the relay URL changed. Then every live webhook schedule gets a new token and HMAC secret (kept in
the Keychain as `webhook/<schedule>/token` and `/secret`, so Settings can show them), is flagged
`sender_update_needed` and listed in `webhookRelay.get` until `webhookRelay.dismiss` clears it. The old
account's URLs cannot be revoked without its key; its mailbox expires after 30 days.
