# Decision records

Foundational decisions for apex, grilled and accepted on 2026-11-29 in OT plan `9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8`, task 1, and in the plans each later record names.

**This set is closed.** Since 2026-11-30, new decisions live in OpenThrottle, in the `## Decisions` section of the plan they were grilled for, and no record is added here. These records stay as read-only history. When a plan's decision changes or overrides one of them, the plan names it by number, and the plan wins. Search OT for "ADR-NN" to find the decisions that touch a record.

| ADR | Decision |
| --- | --- |
| [01](0001-local-only-single-user.md) | Local-only, single user, no sync engine |
| [02](0002-macos-and-ios-first.md) | Polish macOS and iOS in the first release |
| [03](0003-mcp-server-in-rust.md) | Write the MCP server in Rust from day one |
| [04](0004-agent-runner-in-rust.md) | An all-Rust agent runner |
| [05](0005-hooks-as-ot-subcommands.md) | Hooks are subcommands of `ot` |
| [06](0006-first-release-scope.md) | The first release's scope (projects superseded by 24) |
| [07](0007-repository-and-licence.md) | The repository: `OpenThrottle/apex`, private, Apache-2.0 plus EULA |
| [08](0008-ui-framework-decided-by-spike.md) | The UI framework is decided by a spike (superseded by 22) |
| [09](0009-typed-rpc-no-graphql.md) | No GraphQL: a typed RPC defined in the `api` crate |
| [10](0010-phone-pairing-by-qr.md) | The phone pairs by QR code |
| [11](0011-ci-cost-model.md) | CI: Linux on every PR, Apple targets on demand |
| [12](0012-daemon-as-login-item.md) | `otd` runs as a login item |
| [13](0013-data-directory.md) | Data lives in `~/.openthrottle/apex/` |
| [14](0014-json-rpc-with-jsonrpsee.md) | JSON-RPC 2.0 with `jsonrpsee` |
| [15](0015-pinned-tls-private-network.md) | Pinned self-signed TLS, private networks only |
| [16](0016-ios-read-only-offline-cache.md) | iOS keeps a read-only cache while offline |
| [17](0017-text-uuids-v1-ids-kept.md) | IDs are TEXT UUIDs; v1 IDs are kept |
| [18](0018-re-runnable-importer.md) | A re-runnable importer, retired at cutover |
| [19](0019-distribution.md) | Distribution: notarized DMG and TestFlight |
| [20](0020-claude-code-only-at-cutover.md) | Only Claude Code is required at cutover |
| [21](0021-local-logging-and-doctor.md) | Local logging and `ot doctor` |
| [22](0022-swiftui-and-dioxus-both-kept.md) | Keep both UI frameworks: SwiftUI on Apple, Dioxus everywhere |
| [23](0023-markdown-parser.md) | Parse Markdown with pulldown-cmark, plus a small linkify pass |
| [24](0024-chat.md) | Chat comes into scope, owned by the daemon (amends 06) |
| [25](0025-projects-and-repositories.md) | Projects group repositories; plans belong to a project |
| [26](0026-spacing-follows-text-size.md) | Spacing and line heights follow the text size, on a roomier base |
