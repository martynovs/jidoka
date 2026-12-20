# Design: Role Boundaries and Briefs

## Context

`docs/work.md` already separates fetched data from Briefs, reads Guarded paths from the default branch, and verifies Agent CLI flags via `--help`.

## Decisions

- **Role-level `read_only` flag over Triage special-casing:** Generalizing to any Role covers Triage, reviewers, and planners uniformly and reuses the existing `--help` CLI verification Failure path when an Agent version lacks the required flag.
- **Coordinator beside Workers:** Running the Coordinator as a regular Worker slot on a Host remains valid under Jidoka's adopted-Project trust model; OS-level isolation (dedicated user or separate lightweight Host) remains an optional deployment choice.
