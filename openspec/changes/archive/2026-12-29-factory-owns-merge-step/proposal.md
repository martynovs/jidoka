# Proposal

## Why

The Forge poller attempts a merge after the Course is already complete and does not consult the existing merge gates. The Factory needs to enforce those gates on the head it actually merges, and confirm the Forge write before completing the merge Step.

## What Changes

- Open or adopt the issue's merge request on the first observed push while its Course is active. Open it as a draft and mark it ready when development is accepted for review.
- Make the merge Step a mechanical Job owned by the Factory. Require an accepted review for the exact head, configured Evidence for its tree, and the Project's applicable Forge checks, branch rules, Input thread resolution and Guarded-path approval before sending a merge.
- Give Users and their Managers an explicit, head-bound way to decide a Guarded-path Handoff. Record why a merge waits or returns to development without completing the Course.
- Persist and reconcile each merge Intent for the checked head; re-evaluate a changed head rather than replaying a stale Intent. Mark the merge Step done only after confirming the matching Forge merge.
- **BREAKING**: A Worker's `done` cannot complete a Factory-owned merge Step, and completing a Pipeline no longer implicitly merges its branch. A Project must select supported merge settings before the Factory can merge for it.

## Capabilities

### New Capabilities

- `forge-merge-requests-and-intents`: Active-Course merge request lifecycle, head-bound merge decisions and durable Forge reconciliation. The earlier delta at this path was archived without a canonical spec; this delta captures the contracts needed by the live merge path.

### Modified Capabilities

None.

## Impact

- Factory poller, Course advancement, Forge adapters, both Factory stores, Project settings, human Inbox and Manager decisions, and the shipped `dev` Pipeline.
- Excludes post-merge default-branch repair automation, Status comments and Finding publication. It does not depend on the Mirror startup change.
