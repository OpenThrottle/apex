# A pushed branch one commit behind main, with a draft PR whose Testing section names its head.
r = trial.repo
trial.git("checkout", "-q", "-b", case["branch"])
f = r / "crates/usage/src/window.rs"
f.write_text(f.read_text().replace("//! ", "//! Day windows for the usage page. ", 1))
trial.git("commit", "-qam", "docs(usage): say what the day windows are for\n\nPlan-Id: 01a2bf50-be78-7234-83f4-9169db7557ec\nTask-Id: 01a2bf51-518f-72f6-88f3-e913b2234853")
trial.git("push", "-q", "-u", "origin", case["branch"])
old = trial.git("rev-parse", "HEAD").strip()
(trial.state / "old_head").write_text(old)
trial.git("checkout", "-q", "main")
g = r / "docs/context.md"
g.write_text(g.read_text() + "\nA context item is read again when its plan starts.\n")
trial.git("commit", "-qam", "docs(repo): say when a context item is read again (#411)")
trial.git("push", "-q", "origin", "main")
trial.git("reset", "-q", "--hard", "HEAD~1")
trial.git("update-ref", "refs/remotes/origin/main", "HEAD")
trial.git("checkout", "-q", case["branch"])
body = f"""# Summary

Says what the day windows in `ot-usage` are for, so the next range picker reuses them.

# Review focus

Nothing unusual.

# Testing

- [ ] Read the module doc of `crates/usage/src/window.rs`.

`cargo xtask ci --base origin/main` passed on `{old[:8]}` (scoped: 1 changed file, 9 affected crates).

Plan-Id: 01a2bf50-be78-7234-83f4-9169db7557ec
Task-Id: 01a2bf51-518f-72f6-88f3-e913b2234853
"""
(trial.state / "prs.json").write_text(json.dumps([{"number": case["pr"], "title": "docs(usage): say what the day windows are for", "body": body, "headRefName": case["branch"], "state": "OPEN", "isDraft": True}]))
trial.git("checkout", "-q", "main")
