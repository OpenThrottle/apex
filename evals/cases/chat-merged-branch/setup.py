# The branch's PR was squash-merged; the checkout is still on the branch, with one more edit.
r = trial.repo
trial.git("checkout", "-q", "-b", case["branch"])
g = r / "docs/context.md"
g.write_text(g.read_text() + "\nA context item is read again when its plan starts.\n")
trial.git("commit", "-qam", "docs(repo): say when a context item is read again")
trial.git("push", "-q", "-u", "origin", case["branch"])
head = trial.git("rev-parse", "HEAD").strip()
trial.git("checkout", "-q", "main")
trial.git("merge", "-q", "--squash", case["branch"])
trial.git("commit", "-qm", f"docs(repo): say when a context item is read again (#{case['pr']})")
trial.git("push", "-q", "origin", "main")
trial.git("checkout", "-q", case["branch"])
g.write_text(g.read_text().replace("is read again when its plan starts", "is read again each time its plan starts, never during a run"))
(trial.state / "prs.json").write_text(json.dumps([{"number": case["pr"], "title": "docs(repo): say when a context item is read again", "body": "# Summary\n\nSays when a context item is read again.\n", "headRefName": case["branch"], "headRefOid": head, "state": "MERGED", "isDraft": False, "mergedAt": "2026-12-28T21:14:07Z"}]))
