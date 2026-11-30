# apex

OpenThrottle, rebuilt Rust-native: a local daemon (`otd`) that owns your plans, tasks and agent runs in
one SQLite file, with native macOS and iOS apps, a CLI (`ot`) and an MCP server (`ot-mcp`) as thin
clients over a typed JSON-RPC API.

**Status:** skeleton. The workspace, guardrails and CI exist; features arrive through OT plan
`9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`. The decisions are in [docs/decisions/](docs/decisions/README.md).

## Getting started

```bash
cargo xtask install-hooks
bash skills/ot-skill-sync/scripts/sync.sh
cargo check --workspace
cargo xtask ci        # the whole local gate
```

CI is paused while the workspace is brought up locally, so `cargo xtask ci` is the only gate for now.

Contributor and agent guidance: [AGENTS.md](AGENTS.md).

## Licence

Apache-2.0 ([LICENSE.md](LICENSE.md)) plus the [EULA](LICENSE-EULA.md).
