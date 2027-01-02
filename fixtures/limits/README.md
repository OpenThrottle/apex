# Subscription limits fixtures

What Claude Code and Codex answer when asked how much of a subscription is left, one JSON line each, for
`ot-agents`' limits reader and `ot-service`'s `usage.limits.*`. Recorded on 2027-01-01 with no model turn;
every id, name, text and activity figure was replaced, and only the limits themselves are real.

- `claude-no-five-hour.json` (Claude Code 2.1.358): the `get_usage` control response. `five_hour` is null, and
  there are many fields apex never reads: `session` and `behaviors` (session ids and activity) above all.
- `codex-30-day.json` (codex-cli 0.177.3): `account/rateLimits/read` from `codex app-server`. Its one window is
  30 days long, and it is the primary one.
- `http-source.json`: not recorded. The example in T3 Code's `docs/user/usage.md` (at c24d6f4a), which an HTTP quota
  source (`usage.sources.*`) answers with.
