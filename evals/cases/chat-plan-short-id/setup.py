# A plan with one done and two open tasks; the prompt names it the way branch names do.
plan = trial.mcp(("create_plan", {"id": "01a2b7d4-93c1-7e52-8f0a-5b1c66e0d2a9", "title": "Session titles in search", "category": "feature", "author": "samdoe", "description": "Search finds a chat by its title.", "status": "IN_PROGRESS"}))[0]["plan"]
trial.mcp(("create_plan", {"title": "Quieter update notices", "category": "feature", "author": "samdoe"}),
          ("create_tasks", {"planId": plan["id"], "tasks": [{"title": "Add the title column to the search entity", "status": "COMPLETED"}, {"title": "Write the migration for old rows"}, {"title": "Backfill titles from the transcripts"}]}))
trial.seeded = {plan["id"]}
case["prompt"] = case["prompt"].format(short=plan["id"][:8])
