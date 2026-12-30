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
- Then put that URL (or your own route) in otd's webhook relay setting; the default URL constant is
  filled in once OpenThrottle's own instance is deployed. The remote-access setting takes the same host as
  `wss://` ([release.md](release.md#deploying-the-relay)).

As of 2026-12-29 this is proven up to the dry run, and the smoke check against `cf dev`. No real `cf deploy`
has been done yet.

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

otd registers on first use: an Ed25519 seed and an X25519 secret in the Keychain (`webhook-relay/sign-seed`,
`webhook-relay/seal-secret`; a platform with no secret store refuses, no file fallback). It keeps one
`GET /v1/deliveries?wait=25` going with backoff from 1 s to 60 s, opens each sealed request, writes it to
`webhook_inbox` (keyed by relay URL, account and the relay's delivery id, so a repeat inserts nothing) and
only then sends `DELETE /v1/deliveries/<id>`. A lost acknowledgement means the relay returns the delivery
again and the inbox ignores it. The relay URL is `webhook-relay.json` beside the database, set over
`webhookRelay.set`; `DEFAULT_URL` is a `.invalid` placeholder until OpenThrottle's instance is deployed,
and while it is the placeholder otd opens no connection.

A new account is made when the keys are missing, the relay answers 401 "no account" (it forgot otd after 30
days) or the relay URL changed. Then every live webhook schedule gets a new token and HMAC secret (kept in
the Keychain as `webhook/<schedule>/token` and `/secret`, so Settings can show them), is flagged
`sender_update_needed` and listed in `webhookRelay.get` until `webhookRelay.dismiss` clears it. The old
account's URLs cannot be revoked without its key; its mailbox expires after 30 days.
