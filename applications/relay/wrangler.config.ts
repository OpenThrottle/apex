// How `cf` builds the Worker: it has no bundler of its own and calls the Wrangler in node_modules,
// which reads this file. Nobody runs Wrangler directly.
import { defineWranglerConfig } from "wrangler/experimental-config";

export default defineWranglerConfig({
  build: {
    // worker-build refuses a `worker` crate (Cargo.toml) older than itself, so the two versions move
    // together. It is installed into .tools, whatever version is installed globally.
    command:
      "cargo install -q --locked --root .tools worker-build@=0.10.0 && .tools/bin/worker-build --release",
  },
  types: { generate: false },
});
