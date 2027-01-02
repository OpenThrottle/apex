# Diagnostics, privacy, power and agent feedback

What `otd` records about itself, where you read it, what it contacts, and how it behaves on battery (OT plan
`01a2d21b`). Logging and the exporter are ADR-21's; the exporter sends only to an address you give.

## Privacy

- OpenThrottle sends no usage data, crash reports or logs to its makers. There is no telemetry, so there is
  nothing to opt out of.
- Traces are exported only if you give an address, in Settings or in the `OTEL_EXPORTER_OTLP_*` variables.
- A report an agent writes about OpenThrottle is filed only when you approve it.

This is not the same as "nothing leaves this computer". What does is listed below.

### What `otd` contacts by itself

Without a press from you at that moment. "Your forge" is the host of a repository's remote: GitHub (through
your `gh`), GitLab, Bitbucket, Azure DevOps, Codeberg/Forgejo or your own server.

| Host | Why | When | Off |
| --- | --- | --- | --- |
| `api.github.com` | The update feed: the releases of `OpenThrottle/apex` | Shortly after start, then every 6 h | "Check automatically" in Settings › Updates |
| `github.com`, which redirects to GitHub's download hosts | Downloading an update it found | After such a check | As above |
| `registry.npmjs.org` | The newest version of each installed agent CLI | When a client lists the agents; kept 6 h | Not a setting |
| Your forge | State of linked pull requests and chats' branches (2 min), merged pull requests for settling (15 min), `git fetch` before worktree cleanup (hourly) | While repositories have a remote | Slowed or paused by a power profile |
| Your forge | New issues and pull requests for automations triggered by them | Every minute, only with such an automation | Turn the automation off |
| Your forge | Fetching and fast-forwarding the default branch | Every 15 min, only with "Automatically pull the default branch" on (off by default) | That setting |
| `openthrottle-relay.openthrottle.workers.dev` | The webhook relay, run by OpenThrottle ([relay.md](relay.md)) | Only while a webhook automation exists, or a deleted one's token is still to be revoked | Have no webhook automation, or set your own relay |
| Your agents' providers | `otd` starts the agents' own CLIs, which talk to their providers, also to report their sign-in and models | At start and while you use them | Turn the agent off. Each CLI's own telemetry is governed by its own settings; `otd` does not change them |
| The text generation provider you chose: its CLI, `api.anthropic.com`, `api.openai.com`, `openrouter.ai` or your local endpoint | Titles, branch names, commit and pull request text. OpenRouter requests name OpenThrottle (`openthrottle.dev`) as the app | As threads need them | Settings › Models |
| Your local model endpoint | Its list of models | At start, and when the model picker asks | Remove the endpoint |
| Tailscale's certificate authority, through `tailscale cert` | A certificate for your tailnet name | With phone access on and HTTPS enabled on the tailnet; renewed daily | Turn phone access off |

The webhook relay is the one service OpenThrottle's makers run that `otd` can use on its own. It receives each
webhook as the sender posted it, seals it to a key only your `otd` holds, and keeps it for at most 24 hours. As
any server does, it sees the addresses that connect to it.

### What `otd` contacts when you ask, or because you set it up

- `huggingface.co`: the search model, only when you press Download.
- Your forge and issue tracker (`api.linear.app`, your Jira site): anything you or an agent do there, including
  clones and pushes. Feedback goes to `OpenThrottle/apex` on GitHub.
- The remote access relay ([remote-access.md](remote-access.md)): off by default, at the address you enter.
- MCP servers you add and their sign-in servers; linked machines, SSH hosts and devices over SSH. Installing
  `otd` on an SSH host downloads the release from `github.com`.
- 1Password through `op`, usage sources you add, pages you add as project context, and your OTLP receiver.

The apps load profile pictures from your forge and issue tracker. Commands that you, an agent, a loop or an
automation run can contact anything they like.

## Settings › Diagnostics

Read from the connected `otd`, only while the page is open. A paired device needs `admin` to read it; agents
cannot.

- **Resources**: CPU and memory for the last hour, six hours or day. Kept in memory, so it starts again with `otd`.
- **Processes**: `otd`'s child processes with CPU and memory (each including its own children; 100 % is one
  core). Stop asks first, and works only in the app on `otd`'s computer.
- **Recent failures**: errors, warnings and failed spans, grouped. Press one to filter the log by it.
- **Logs**: the daemon's log, live, filtered by level or text. Secrets and home paths are masked before a line
  leaves `otd`.
- **Traces**: count, failures and latency per span name, and the slowest spans.
- **OpenTelemetry export** and **Agent feedback**: below.

## Trace files

`otd` writes one JSON line per finished span to `trace.<date>.jsonl` beside its logs. Only spans of
OpenThrottle's own crates at info level or above are written.

```json
{"trace_id":"4bf92f3577b34da6a3ce929d0e0e4736","span_id":"00f067aa0ba902b7","name":"rpc","start_ms":1799000000000,"duration_us":412,"outcome":"ok","attributes":{"rpc.method":"plan.get","rpc.caller":"local"}}
```

| Field | Holds |
| --- | --- |
| `trace_id`, `span_id`, `parent_id` | 32 and 16 hex digits; `parent_id` only under another span |
| `name` | `rpc`, `job`, `turn`, `loop_turn`, `agent_process`, `git`, `textgen` or `embed` |
| `start_ms`, `duration_us` | Unix milliseconds; microseconds |
| `outcome` | `ok`, `error` or `cancelled` |
| `error_code` | A short token, never a message |
| `attributes` | Only the keys below; a value over 128 bytes is dropped |

Allowed attributes: `rpc.method`, `rpc.caller`, `job.kind`, `job.attempt`, `driver`, `model`, `git.subcommand`,
`thread_id`, `plan_id`, `run_id`, `first_event_ms`, `textgen.kind`, `embed.kind`. A span never holds a prompt,
a reply, command arguments, a path, a repository name, a URL or an error message. The list is `ATTRIBUTES` in
`crates/trace/src/lib.rs`; a new key must never be able to hold content.

A day's file stops at 100 MB. Files are deleted with the logs (`logs.retentionDays`, 7 by default).

## `ot trace summary`

Reads the trace files itself, so it works with `otd` stopped.

```bash
ot trace summary --since 30m      # 90s, 30m, 12h, 7d; without it, everything kept
ot trace summary --limit 50       # span names listed (25)
ot trace summary --json           # durations in microseconds
```

Per span name: count, failed, cancelled, failure rate (failed over all spans), p50, p95 and max. The folder is
`--log-dir` or `OTD_LOG_DIR`, else `logs` beside `--db` or `--socket`, else `~/.openthrottle/apex/logs`.

## OpenTelemetry export

Off until there is an address. Enter one in Settings › Diagnostics (`diagnostics.otlpTracesUrl`), such as
`http://localhost:4318`, and press Test. A change applies without a restart. Only traces are sent, not metrics
or logs: the same spans, with the same attributes, as the trace files.

| Variable | Does |
| --- | --- |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | The whole address; wins over everything |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | The base address (`/v1/traces` is added); wins over the setting |
| `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL`, `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` (default) or `http/json`; `grpc` is an error |
| `OTEL_EXPORTER_OTLP_TRACES_HEADERS`, `OTEL_EXPORTER_OTLP_HEADERS` | Headers, such as a token. They also go with a saved address, and are never saved or shown |

- A saved address with no path gets `/v1/traces`; it may not hold a user name, query or fragment.
- Redirects are not followed. A request times out after 5 s and is not retried; spans are dropped while the
  receiver is down. The OpenTelemetry timeout variables are ignored.
- The variables are read from `otd`'s environment. The login item takes only `PATH` from your shell, so
  variables set in a shell profile do not reach it.

## Power profiles

Settings › General › Background activity (`power.profile`). A profile paces optional background work. It never
touches running turns, loops or automations.

| Work | Performance, Balanced | Battery saver |
| --- | --- | --- |
| Pull the default branch | 15 min | 60 min |
| Watch pull requests | 2 min | 10 min |
| Scan usage | 5 min | 30 min |
| Check merged pull requests to settle | 15 min | 30 min |
| Clean up worktrees | 1 h | 2 h |
| Check for updates | 6 h | 12 h |
| Ask a local endpoint for its models | once at start | once at start |

| Profile | Optional work pauses |
| --- | --- |
| Performance | Never |
| Balanced (default) | In Low Power Mode |
| Battery saver | On battery (a UPS counts) or while the screen is locked |

Watching pull requests slows but never pauses, because it wakes agents. Work that fell due during a pause runs
once when it ends. What you ask for (Refresh, Pull now, Check for updates) runs at once. Battery, lock and Low
Power Mode are read on macOS only; elsewhere a profile changes intervals.

## Keeping the Mac awake (macOS)

| Hold | When | Display |
| --- | --- | --- |
| Keep awake while agents work (`duringTurns`, on by default) | While a chat turn runs. A turn waiting for your answer holds for 30 minutes more. Battery saver releases it on battery | May sleep and lock |
| Loops and automation runs | While they run; no switch | May sleep and lock |
| Keep this Mac awake (off by default) | All the time `otd` runs | Stays on and unlocked |

`pmset -g assertions` shows what is held.

## Agent feedback

An agent can write a report about OpenThrottle itself, with the `send_feedback` tool of `ot-mcp`, or
`ot feedback send` for an agent that takes no MCP servers (`ot feedback --help`). Settings › Diagnostics ›
Agent feedback (`feedback.agents`) chooses Off, When I ask (default) or Also on problems.

- A report is kept as pending. The turn does not wait. Answer it on its card in the thread or in Settings, in the
  app on `otd`'s computer.
- Approving files exactly the title and body shown, as a **public** issue on `OpenThrottle/apex` with your `gh`.
  The conversation is not included.
- Before it is stored, the text is scrubbed of secrets, paths, URLs and the names of your repositories and
  projects. Scrubbing cannot know every private name, so read it before approving.
- At most 3 reports a turn, and one per subject in 24 hours. Each text is at most 300 characters, the subject 80.

`ot feedback list` shows every report and where it stands.

## Where everything is stored

Under `~/.openthrottle/apex` by default.

| What | Where |
| --- | --- |
| Logs | `logs/otd.<date>.log` |
| Traces | `logs/trace.<date>.jsonl` |
| Agent feedback reports, and the settings `power.profile`, `feedback.agents`, `diagnostics.otlpTracesUrl` | `otd.db` |
| Keep-awake switches | `keep-awake.json`, beside the database |
| Resource history | Memory only, 24 hours |
