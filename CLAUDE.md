# CLAUDE.md

Everything that applies to every agent lives in [AGENTS.md](./AGENTS.md). This file adds only what is
specific to Claude Code.

## Claude Code config

`.claude/settings.json` and `.mcp.json` are generated from `.agents/agent-config.json` by
`cargo xtask agent-config`; never hand-edit them. `.claude/skills/` is generated and gitignored: run
`bash skills/ot-skill-sync/scripts/sync.sh` to create it, and edit skills in `skills/`.

## Picking the right models for workflows and subagents

Rankings, higher = better. Cost reflects what I actually pay, not list price. Intelligence is how hard a
problem you can hand the model unsupervised. Taste covers UI/UX, code quality, API design, and copy.

| model    | current version | cost | intelligence | taste |
| -------- | --------------- | ---- | ------------ | ----- |
| `sonnet` | Sonnet 5.5      | 5    | 6            | 7     |
| `opus`   | Opus 5.5        | 4    | 8            | 8     |
| `fable`  | Fable 5.2       | 2    | 9            | 9     |

How to apply:

- These are defaults, not limits. If a cheaper model's output doesn't meet the bar, redo the work with a
  smarter model without asking. Judge the output, not the price tag.
- Cost is a tie-breaker only; when axes conflict for anything that ships, intelligence > taste > cost.
- Bulk/mechanical work (clear-spec implementation, data analysis, migrations): sonnet.
- Anything user-facing (UI, copy, API design) needs taste ≥ 7.
- Reviews of plans/implementations: fable or opus, optionally sonnet as an extra independent perspective.
- Never use Haiku.
- Use the aliases `sonnet` / `opus` / `fable` in the Agent/Workflow model parameter; they resolve to the
  latest version in each family.
