# The user has written plans before, as every real daemon's user has.
seeded = trial.mcp(("create_plan", {"title": "Quieter update notices", "category": "feature", "author": "samdoe", "description": "Show an update notice once a day."}))
trial.seeded = {seeded[0]["plan"]["id"]}
