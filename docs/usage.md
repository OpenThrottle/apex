# Usage, cost and limits

OpenThrottle shows what your agents used, what that would cost at API prices, and how much of your
subscriptions is left. The Usage page has a **History** view and a **Limits** view, both over this computer and
every linked machine. `ot usage` prints the same figures as JSON for the machine it runs on.

Costs are estimates. A subscription does not bill per token, so they can differ from what you pay.

## What is read, and your consent

Nothing is read until you allow it. Each agent has two switches, kept by `otd` on the machine the agent runs on:

| Switch | What it lets `otd` read |
| --- | --- |
| Usage history | The transcripts the agent's command-line tool keeps on disk: token counts, costs, and the names of skills called. The text of a conversation is never stored |
| Subscription limits | How much of your subscription is left. `otd` asks the agent's own command-line tool, which uses its own sign-in |

The Usage page asks once for each installed agent. **Not now** counts as no. Both switches are in Settings › Agent
CLIs, where you can change your mind.

- Claude Code and Codex have both switches. No other agent's usage is read.
- History stayed on for an agent whose usage was already stored before the switches existed.
- Turning history off stops the reading and deletes nothing. Turning it on again catches up.
- Agents cannot change a switch. A paired device with full access can.

## Prices and mapping

A call costs the first of these that exists:

1. your own price for its model
2. the cost the agent reported, or the shipped list price, stored when the call was read
3. your own price for the model it is mapped to
4. the shipped list price of the model it is mapped to

With none of them the call is **unpriced**. It is counted apart and never added as $0. An **approximate** call
has a cost, but how it was billed was not recorded, so the usual billing was assumed.

**Model prices** on the Usage page sets both of your own choices:

- **A price**, in USD per million input, output, cache read and cache write tokens. It is for that exact model id, and
  has no dearer rate for long prompts.
- **Map to**, which counts a model's calls in another model's row. It goes one step and stays within one agent.

They apply when usage is shown, and stored calls never change. Removing a price or a mapping brings back exactly
the old figures. Each machine has its own prices.

## Limits

Usage › Limits shows one card per account, and `/usage-limits` in a thread shows the account its agent uses.

- Limits are read only when someone opens one of those, and at most every 5 minutes. Claude Code can take 20
  seconds or more to answer.
- The last good reading is kept with its time. When a later try fails, it stays, with the reason beside it.
- The windows differ by plan, so do not expect a 5-hour and a weekly one. Accounts are never averaged.
- Banked Codex reset credits are shown. Nothing in OpenThrottle spends one. Claude's are not shown.
- An agent that runs on an API key has no subscription limits.

## HTTP quota sources

A source is an address of yours that reports quotas, for a plan that no agent reports. Add, test, edit and remove
them in Settings › Agent CLIs. Their accounts show under Usage › Limits.

`otd` sends a GET, with `Authorization: Bearer <token>` when you saved a token, and expects T3 Code's format:

```json
{
  "version": 1,
  "accounts": [
    {
      "id": "primary",
      "label": "My coding plan",
      "providerInstanceId": "codex",
      "windows": [
        {
          "id": "monthly",
          "kind": "monthly",
          "label": "Monthly budget",
          "usedPercent": 35,
          "resetsAt": "2027-02-01T00:00:00Z"
        }
      ]
    }
  ]
}
```

| Field | Rule |
| --- | --- |
| `version` | `1` |
| `id`, `label` | Required on accounts and windows. An `id` is unique in its list |
| `providerInstanceId` | Optional. An agent's id, such as `claude` or `codex`, lists the account under that agent |
| `kind` | `session`, `weekly`, `monthly` or `other` |
| `usedPercent` | A number. Below 0 counts as 0, and above 100 as 100 |
| `resetsAt` | Optional. A date and time with its offset |

An account that breaks a rule is skipped with the reason, and the others are still read.

- The address is `https`. Plain `http` works only for this computer or a private address.
- An answer has 10 seconds and 1 MiB. Redirects are followed only within the same host.
- The token is in the secret store, or is a 1Password reference. It is never shown again, and never sent to another
  host. A key in the address itself is stored as plain text, so use the token field.

CLIProxyAPI hubs are not supported.

## From the command line

Run these on the machine whose usage you want. Each prints one JSON object on stdout.

```sh
ot usage limits
ot usage tokens
ot usage cost --since 2026-12-01 --until 2026-12-31
```

An error goes to stderr with a non-zero exit code, and stdout stays empty. `otd` must be running. `--socket` or
`OTD_SOCKET` picks another one.

Times are UTC, such as `2027-01-01T09:30:00.000Z`. Days are calendar days in the machine's own time zone, as on the
Usage page, and `timeZone` names it.

### `ot usage tokens` and `ot usage cost`

`--since` and `--until` are dates as `YYYY-MM-DD`, both included. Without `--until` the range ends today, and without
`--since` it is 30 days long. The most is 366 days. Your prices and mappings apply.

```json
{
  "since": "2026-12-31",
  "until": "2026-12-31",
  "timeZone": "Europe/Amsterdam",
  "lastScannedAt": "2027-01-01T09:30:00.000Z",
  "totals": { "costUsd": 4.2, "calls": 13, "unpricedCalls": 1, "approximateCalls": 0 },
  "days": [
    {
      "date": "2026-12-31",
      "costUsd": 4.2,
      "calls": 13,
      "unpricedCalls": 1,
      "approximateCalls": 0,
      "models": [
        {
          "agent": "claude",
          "model": "claude-opus-5-5",
          "mergedModels": [],
          "costUsd": 4.2,
          "calls": 12,
          "unpricedCalls": 0,
          "approximateCalls": 0,
          "customPrice": false
        },
        {
          "agent": "claude",
          "model": "claude-preview",
          "mergedModels": [],
          "costUsd": null,
          "calls": 1,
          "unpricedCalls": 1,
          "approximateCalls": 0,
          "customPrice": false
        }
      ]
    }
  ],
  "accessRequests": [{ "agent": "codex", "history": "unanswered" }]
}
```

- `days` has every day of the range. A day without calls has no `models`.
- `costUsd` is `null` when none of the calls has a price. Check `unpricedCalls` before you trust a total.
- `mergedModels` are the ids counted in that row because you mapped them.
- `accessRequests` are the agents whose history you have not allowed (`unanswered` or `refused`), so their calls may
  be missing.
- `tokens` has the same shape with `input` (uncached), `output`, `cacheRead`, `cacheWrite`, `reasoning` and `total` in
  place of the cost fields. `reasoning` is part of `output`, so `total` does not add it again.

Neither command scans first. `lastScannedAt` says how fresh the figures are, and `otd` scans every few minutes.

### `ot usage limits`

It prints what was last read. It starts no agent and calls no source, so open Usage › Limits in the app for
newer figures. It refuses to run in an agent's shell, because it prints the emails of your accounts.

```json
{
  "accounts": [
    {
      "agent": "codex",
      "account": "acct-1",
      "email": "dev@example.com",
      "plan": "plus",
      "readAt": "2027-01-01T09:30:00.000Z",
      "windows": [
        {
          "id": "codex:43200",
          "label": "Monthly",
          "kind": "monthly",
          "durationMinutes": 43200,
          "percentLeft": 65,
          "resetsAt": "2027-01-20T00:00:00.000Z",
          "resetSinceRead": false
        }
      ],
      "resetCredits": { "available": 2, "nextExpiresAt": null }
    }
  ],
  "quotaSources": [],
  "notices": [
    {
      "kind": "failed",
      "agent": "codex",
      "source": null,
      "account": "acct-1",
      "at": "2027-01-01T09:40:00.000Z",
      "message": "Codex did not answer when asked for its limits."
    }
  ]
}
```

- `percentLeft` is `null` and `resetSinceRead` is `true` once a window started again after it was read.
- `quotaSources` has each HTTP source with its `id`, `label` and `accounts`. Those accounts have `account`, `label`,
  `agent`, `readAt` and `windows`.
- `notices` say why a reading is missing or old. `kind` is `failed`, `notRead`, `notAllowed`, `notInstalled`,
  `notSignedIn` or `apiKey`. An agent that reports no limits at all gets no notice.
