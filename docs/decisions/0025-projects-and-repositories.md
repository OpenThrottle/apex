# ADR-25: Projects group repositories; plans belong to a project

- **Status:** Accepted
- **Date:** 2026-11-30
- **Supersedes:** [ADR-06](0006-first-release-scope.md), for projects only
- **Source:** OT plan `15d78be4-128f-4db4-b0cd-3cac9b1b3b18`, task 1 (grilled with the user)

## Context

ADR-06 left projects out of the first release. The user works across many codebases, so a plan
needs a home bigger than one repository. apex already has repositories and their checkouts
(migration 0008), but `plans.repository_id` is plain text with no foreign key, and neither app
shows repositories. v1 models projects as cross-repository initiatives: `projects`, a
many-to-many `project_repositories`, and `plans.project_id`.

## Decision

Projects are in scope for the first release. Everything else ADR-06 lists stays out.

**The model**

- A **project** groups one or more repositories, and a repository can belong to several projects
  (many-to-many, as in v1).
- A **plan** belongs to at most one project, and through it to the project's repositories.
  Deleting a project clears the plans' link (`SET NULL`) and keeps the plans.
- `plans.repository_id` becomes a real foreign key and keeps its meaning: **the repository the
  OT Loop runs in.** When a plan has both, the repository must be one of the project's.

**The run target**

The plan's repository if it has one. Otherwise, the project's repository if the project has
exactly one. Otherwise, the run is refused before any worktree is made, and the error names the
candidates so the user can pick one on the plan.

**Project identity**

- **Badge:** the avatar if there is one, otherwise the abbreviation on the project's color.
- **Abbreviation:** 1–3 uppercase letters or digits. It is stored as null and derived from the
  name ("OpenThrottle Apex" → "OA"), so a rename updates it. Setting one by hand pins it.
- **Color:** `#RRGGBB`, always stored. A new project gets one from a curated palette of about 12
  hues in `design-tokens`, each contrast-checked for white text in light and dark mode. The pick
  is seeded by the project id, so re-running the v1 import (ADR-18) gives the same colors. The
  user can set any color.
- **Avatar:** a BLOB in its own SQLite table, so the single data file (ADR-13) holds everything
  and the image reaches the phone over RPC. PNG, JPEG or WebP only, at most 512 KB. Clients
  downscale to about 256 px before upload, and the daemon only validates. A project carries an
  `avatarVersion`, so lists never inline bytes and clients cache by (id, version). The cache
  includes the iOS offline cache (ADR-16).

**Deleting and archiving repositories**

- A repository is **archived** rather than deleted once it has history (checkouts or work-ledger
  rows). Archiving hides it from pickers and lists and keeps its checkouts and ledger. A hard
  delete is refused while any history remains.
- When a repository is deleted, plans that ran in it lose that link (`SET NULL`) and fall back to
  the run-target rule above.
- Unlinking a repository from a project is refused while one of the project's plans still runs in
  it.

**Navigation**

Both apps get two new tabs: **Projects** and **Repositories**, next to Plans and Search.

## Consequences

- `plans` is rebuilt in a migration, because SQLite cannot add a foreign key with ALTER. Repository
  ids that no longer match a repository are cleared first.
- The importer carries v1 projects, their repositories and `plans.project_id`. v1 has no color or
  abbreviation: imported projects get the seeded color and a derived abbreviation.
- `ot-mcp` mirrors v1's project tools (`list_projects`, `add_plan_to_project`, …), so the
  `ot-plans` skill keeps working after cutover.
- Still out of scope: ordering plans within a project (v1's `project_sort_order`), favorite
  projects, project-level skills and tags, and runs that span several repositories.
