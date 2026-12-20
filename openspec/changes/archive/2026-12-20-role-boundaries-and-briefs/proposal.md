# Proposal: Role Boundaries and Briefs

## Why

Read-only Roles (such as Triage, reviewers, and planners) currently rely only on Brief text not to execute commands or treat untrusted Forge text as orders; `.jidoka/` config outside Guarded paths and required `wrq` jobs was not explicitly restricted to the default branch; review-fix loops can drift into scope creep or patch endlessly around a flawed abstraction; and Agents can burn tokens editing code before discovering a broken `mise`/`wrq` environment.

## What Changes

- Add a first-class `read_only` boolean property on Roles, enforced per Agent kind at the Outpost driver level (verified alongside `--help` flag checks), wrapping fetched Forge text in keyed fence delimiters and taint-marking outputs passed to the Coordinator or downstream Roles.
- Require *all* `.jidoka/` Project configuration (Pipelines, Strategies, Brief sections, skills, cleanup commands, Guarded paths, required `wrq` jobs) to be read exclusively from the default branch (by the Factory from the Forge, and by the Outpost from its Mirror), never from an issue's Worktree.
- Strengthen fixed Brief sections: keep original Forge issue intent distinct from planner/Coordinator notes, require a pre-edit read-only `mise`/`wrq` dry-run in the default developer Brief, and require self-contained outcome language in Coordinator and Manager human-facing Messages.
- Add Coordinator escalation on repeated same-theme Findings across Step visits and require a 5-part structured Escalation format.

## Capabilities

### New Capabilities
- `read-only-role-fence`: First-class `read_only` Role flag enforced per Agent kind with CLI flag verification, keyed fence delimiters on Forge reads, and taint-marked outputs.
- `trusted-default-branch-config`: Loading all `.jidoka/` Project configuration exclusively from the default branch rather than an issue's Worktree.
- `brief-and-escalation-discipline`: Fixed Brief sections for intent separation, pre-edit environment dry-run, outcome-language Messages, repeated same-theme Finding escalation, and 5-part structured Escalations.

### Modified Capabilities

## Impact

- `docs/work.md` (already updated).
- Role configuration schema, Outpost Agent driver launch & `--help` verification (`crates/outpost-driver`, `crates/outpost-cli`), Factory/Mirror `.jidoka/` config loader, and fixed Brief sections.
