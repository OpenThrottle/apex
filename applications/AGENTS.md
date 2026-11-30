# applications/AGENTS.md

Binaries only. Each one is a thin shell over the crates: argument parsing, wiring and process
lifecycle, nothing a test would want to call directly. Logic that a second binary could use belongs in
a crate.

| Folder | Binary | Role |
| --- | --- | --- |
| `daemon/` | `otd` | Owns the SQLite file, the job runner and agent runs; serves the `api` over a Unix socket and TCP+TLS (ADR-09, ADR-12) |
| `cli/` | `ot` | The command line; agent hooks run as `ot hook <event>` (ADR-05); `ot doctor` reports health (ADR-21) |
| `mcp/` | `ot-mcp` | The MCP server over stdio, talking to `otd` through `ot-client` (ADR-03) |
| `app/` | `ot-app` | The app shell over `ot-ui`; the framework is decided by the UI spike (ADR-08) |

Only `otd` may depend on `ot-service` and the backend crates; every other binary reaches the daemon
through `ot-client`. `cargo xtask check-boundaries` enforces it.
