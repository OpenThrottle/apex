// A smoke check of a running relay: `npm run smoke -- <base url>`, against `npx cf dev` or a
// deployed Worker (docs/relay.md). It acts as an otd with throwaway keys and as a webhook sender,
// prints a line per check and exits 1 if any failed.
//
// It deletes the mailbox account it registers. The splice's `Account` object has no delete call: it
// keeps this run's throwaway public key until its 30-day idle sweep.
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";

const TIMEOUT_MS = 15_000;
const MAX_BODY = 1024 * 1024; // `MAX_BODY` in crates/webhook-wire/src/wire.rs

let base;
try {
  base = new URL(process.argv[2]);
} catch {
  console.error("usage: npm run smoke -- <base url>, for example http://localhost:8787");
  process.exit(2);
}

const sha256 = (data) => createHash("sha256").update(data).digest();
const rawPublicKey = (key) => key.export({ format: "der", type: "spki" }).subarray(-32);

function newIdentity() {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  const raw = rawPublicKey(publicKey);
  return {
    account: sha256(raw).subarray(0, 16).toString("hex"),
    publicKey: raw.toString("hex"),
    sign: (message) => sign(null, message, privateKey).toString("hex"),
  };
}

function request(method, path, { body, headers } = {}) {
  return fetch(new URL(path, base), {
    method,
    headers,
    body,
    signal: AbortSignal.timeout(TIMEOUT_MS),
  });
}

/** A request signed as otd signs it (crates/webhook-wire/src/sign.rs). */
function signed(who, method, path, body = "") {
  const timestamp = Date.now();
  const message = [
    "openthrottle-webhook-relay-v1",
    method,
    path,
    timestamp,
    sha256(body).toString("hex"),
  ].join("\n");
  return request(method, path, {
    body: body || undefined,
    headers: {
      "x-ot-key": who.publicKey,
      "x-ot-timestamp": String(timestamp),
      "x-ot-signature": who.sign(Buffer.from(message)),
    },
  });
}

/** Connect to `account`'s splice as otd: "accepted", or the code the relay closed with. */
function connectSplice(who, account) {
  const url = new URL(`/o/${account}`, base);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    const timer = setTimeout(() => finish(reject, new Error("timed out")), TIMEOUT_MS);
    const finish = (settle, value) => {
      clearTimeout(timer);
      settle(value);
      socket.close();
    };
    let challenged = false;
    socket.onmessage = ({ data }) => {
      try {
        const message = JSON.parse(data);
        if (challenged) {
          finish(resolve, message.ok === true ? "accepted" : data);
          return;
        }
        challenged = true;
        const signature = who.sign(
          Buffer.concat([
            Buffer.from(`openthrottle-relay-v1\0${account}\0`),
            Buffer.from(message.challenge, "hex"),
          ]),
        );
        socket.send(JSON.stringify({ publicKey: who.publicKey, signature }));
      } catch (error) {
        finish(reject, error);
      }
    };
    socket.onclose = ({ code }) => finish(resolve, code);
    socket.onerror = () => finish(reject, new Error("the WebSocket failed"));
  });
}

let failed = 0;
async function check(name, expected, run) {
  let actual;
  try {
    actual = await run();
  } catch (error) {
    actual = `${error.message}${error.cause?.code ? ` (${error.cause.code})` : ""}`;
  }
  const ok = actual === expected;
  if (!ok) failed += 1;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: ${actual}${ok ? "" : `, expected ${expected}`}`);
}

const otd = newIdentity();
const token = `${otd.account}.${randomBytes(24).toString("hex")}`;
const hook = async (to, body) => (await request("POST", `/h/${to}`, { body })).status;
const pull = async () => (await signed(otd, "GET", "/v1/deliveries?wait=1")).json();
const statuses = ({ deliveries }) => deliveries.map(({ status }) => status).join(", ");

try {
  await check("register an account", 200, async () => {
    const sealKey = rawPublicKey(generateKeyPairSync("x25519").publicKey).toString("hex");
    return (await signed(otd, "PUT", "/v1/account", JSON.stringify({ sealKey }))).status;
  });
  await check("add a webhook token", 204, async () => {
    const hash = sha256(token).toString("hex");
    return (await signed(otd, "PUT", `/v1/tokens/${hash}`)).status;
  });
  await check("first delivery", 202, () => hook(token, '{"n":1}'));
  await check("second delivery", 202, () => hook(token, '{"n":2}'));
  await check("a body over 1 MiB", 413, () => hook(token, Buffer.alloc(MAX_BODY + 1)));
  await check("an unknown token", 404, () =>
    hook(`${otd.account}.${randomBytes(24).toString("hex")}`, "{}"),
  );
  await check("pull what is held", "accepted, accepted, tooLarge", async () =>
    statuses(await pull()),
  );
  await check("acknowledge the first", 204, async () => {
    const [first] = (await pull()).deliveries;
    return (await signed(otd, "DELETE", `/v1/deliveries/${first.id}`)).status;
  });
  await check("it does not come back", "accepted, tooLarge", async () => statuses(await pull()));
  await check("the splice takes a new key", "accepted", () => connectSplice(otd, otd.account));
  await check("the splice takes it again", "accepted", () => connectSplice(otd, otd.account));
  await check("the splice refuses another key", 4001, () =>
    connectSplice(newIdentity(), otd.account),
  );
} finally {
  await check("delete the account", 204, async () =>
    (await signed(otd, "DELETE", "/v1/account")).status,
  );
  await check("its webhook is gone", 404, () => hook(token, "{}"));
}

console.log(failed === 0 ? "the relay works" : `${failed} failed`);
process.exit(failed === 0 ? 0 : 1);
