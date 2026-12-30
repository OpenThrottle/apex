// The relay Worker for `cf` (docs/relay.md § Deploying). Deploying is the user's step: nothing here
// runs from the gate. `cf migrate` does not support Rust Workers, so this file is written by hand.
import { bindings, defineConfig, exports } from "cf/config";

const name = "openthrottle-relay";

export default defineConfig({
  worker: {
    name,
    compatibilityDate: "2025-01-01",
    // What `worker-build` writes; wrangler.config.ts runs it.
    entrypoint: "build/index.js",
    env: {
      // One Durable Object per relay account. It holds no secret: the account's public key and when
      // otd was last here, which is all a blind splice needs.
      ACCOUNT: bindings.durableObject({ worker: name, exportName: "Account" }),
      // The webhook mailbox (plan 01a2a1b8): one object per account, holding sealed deliveries for 24
      // hours. See docs/relay.md.
      MAILBOX: bindings.durableObject({ worker: name, exportName: "Mailbox" }),
    },
    // Every live class and its storage. This replaces Wrangler's migrations, and `sqlite` matches the
    // `new_sqlite_classes` they were first declared with: never change it for a deployed class.
    exports: {
      Account: exports.durableObject({ storage: "sqlite" }),
      Mailbox: exports.durableObject({ storage: "sqlite" }),
    },
  },
});
