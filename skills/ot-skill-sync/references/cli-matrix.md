# Which CLI reads what

Read before changing the `AGENT_SKILL_DIRS` defaults. Dated history: the fan-out list is derived from this verified matrix, not an assumption.

All of these CLIs read the [Agent Skills](https://agentskills.io/) `SKILL.md` standard; they differ only in which directories they scan.

## In-repo matrix (verified 2026-08-26)

Read off the installed binaries/bundles at the versions shown — the CLIs' own shipped docs and path constants, not vendor marketing. Re-verify before changing the fan-out list.

| CLI                   | version    | `.agents/skills` | `.claude/skills` | other dir it also scans              | reached by this layout   |
| --------------------- | ---------- | :--------------: | :--------------: | ------------------------------------ | ------------------------ |
| claude (Claude Code)  | 2.1.232    |        —         |        ✅        | —                                    | ✅ fan-out               |
| cursor (cursor-agent) | 2026.09.10 |        ✅        |        ✅        | `.cursor/skills`                     | ✅ stage 1               |
| grok (Grok Build)     | 1.0.5      |        ✅        |        ✅        | `.grok/skills`                       | ✅ stage 1               |
| antigravity (`agy`)   | 1.1.21     |        ✅        |        —         | — (global `~/.gemini/config/skills`) | ✅ stage 1               |
| codex                 | 0.145.0    |        —         |        —         | — (global `$CODEX_HOME/skills`)      | ❌ no in-repo dir exists |
| pi                    | 1.9.1      |        ✅        |        —         | `.pi/skills`                         | ✅ stage 1               |
| goose                 | 1.63.0     |        ✅        |        ✅        | `.goose/skills`                      | ✅ stage 1               |
| cline                 | 3.0.76     |        ✅        |        ✅        | `.cline/skills`, `.clinerules/skills` | ✅ stage 1 and fan-out  |
| hermes                | 1.0.2      |        ✅        |        —         | `.hermes/skills`                     | ✅ stage 1               |
| opencode              | 1.18.16    |        —         |        —         | `.opencode/skill(s)`                 | ❌ not in the default    |

Notes on the two ❌ rows and the surprises above:

- **codex 0.145.0 has no in-repo skills dir at all.** Skills live only in `$CODEX_HOME/skills` (`~/.codex/skills`). Its `.agents/` handling is plugin-marketplace manifests, not skills. Nothing in-repo can reach it. (Cursor reads `.codex/skills` — that is Cursor's compat scan, not codex's own.)
- **opencode 1.18.16** reads project skills from `.opencode/skill(s)/<name>/SKILL.md`, and its "external" auto-scans are **home-scoped only** (`~/.claude/skills`, `~/.agents/skills` — disableable via `OPENCODE_DISABLE_EXTERNAL_SKILLS`). Add `.opencode/skill` to `AGENT_SKILL_DIRS` if a repo needs it; it is deliberately not a default.
- **Antigravity needs no fan-out.** `agy` discovers `<workspace>/.agents/skills/<name>/` natively (plus the global `~/.gemini/config/skills/` and an `.agents/skills.json` manifest), so stage 1 already covers it.
- **The last column is additive, not exclusive — read it with the two ✅ columns, never alone.**
  Cursor is the row that invites the misreading: `.cursor/skills` in that column does **not** mean
  Cursor needs one. Its ✅ under `.agents/skills` is what matters, and that is why this repo
  deliberately generates no `.cursor/skills` — consistent with the drift rule in § What `--check`
  validates below. Re-verified 2026-09-14 against cursor-agent 2026.09.10: the shipped bundle
  carries path constants for `.cursor/skills`, `.agents/skills`, `.claude/skills`, `.grok/skills`
  and `.codex/skills` — Cursor scans all five, so naming any one of them as "Cursor's skills dir"
  is the error. Only the cursor row was re-probed; the other rows still stand at 2026-08-26.
- **pi 1.9.1 reads `.agents/skills` only in a project it trusts** (added 2026-12-11; `.pi/skills` too). OpenThrottle runs it with `--no-approve`, so nothing in the repo's `.pi/` loads, and names `.agents/skills` with `--skill`.
- **goose 1.63.0 was read from its source** (added 2026-12-11, `crates/goose/src/skills`), and run. It also reads `.agents/plugins/<name>/`, whose hooks run commands when it starts: OpenThrottle turns a repo's plugins off for its runs.
- **cline 3.0.76 reads all four dirs, so its fan-out is belt and braces** (added 2026-12-11 from its source, `sdk/packages/shared/src/storage/paths.ts`, and `cline config --json`). `.cline/skills` is in the default list for a Cline that reads nothing else. Under `--yolo`, which is how OpenThrottle runs it, Cline has no `skills` tool: a skill loads only as a slash command at the start of the prompt, or when the model opens its file.
- **hermes 1.0.2 reads `.agents/skills` only in a project it trusts** (added 2026-12-11; `.hermes/skills` too). OpenThrottle names the checkout's and `~/.agents/skills` in its config instead. Hermes also **rewrites** the skills it loads, so OpenThrottle runs it in a macOS sandbox where every skill folder is read-only: a Hermes run cannot edit a skill, by design.
- **Claude Code 2.1.232 does not read `.agents/skills`.** `.claude/skills` is its only in-repo skills dir, which is exactly why the fan-out exists.

Several CLIs additionally read per-tool **global** dirs (`~/.claude/skills`, `~/.codex/skills`, `~/.grok/skills`, `~/.gemini/config/skills`) that live outside any repo and are not part of this layout.
