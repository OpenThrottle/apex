# Fixture themes

Written by hand for the import tests and the `theme-import-light` scenario of `cargo xtask verify-app`.
None is copied from a published theme: the names and colours are made up, and only the keys follow
each format. Keep it that way when you add one.

| File | Format |
| --- | --- |
| `openthrottle.json` | Ours, in the full form, with both sides, syntax colours and CSS |
| `t3-export.json` | T3 Code's export: `version`, `colors` by role, the other side in `variants` |
| `t3-short.json` | T3 Code's short form: `canvas`, `accent` and a few roles |
| `harbor-dark-color-theme.json` | A VS Code colour theme with comments and trailing commas |
| `harbor-light-color-theme.json` | Its light half, which has no `type` |
| `vscode-include.json` | A VS Code theme that builds on another file |
| `not-a-theme.json` | JSON that is no theme |
