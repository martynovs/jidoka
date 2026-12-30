# From an issue to Jobs

Pipelines include dev, architecting, planning, sync and UI design. They are configured in the [configuration layers](./briefs.md#configuration-layers). The Pipeline of an issue is recorded in the Factory, not on the Forge.

The Factory shows its state on the Forge with labels on the issue or merge request. The labels are a configured set (defaults, and per-Project overrides in the [configuration layers](./briefs.md#configuration-layers)); the Factory writes only that set, and never acts on a label, only on its internal state.

## Triage

An issue the Factory has no record of is unregistered, and goes through a Job in the Triage Role: the Agent has access to the Project's labels and Pipelines configuration and decides from its Brief how to move forward, such as assigning a Pipeline or skipping the issue, since the Factory hardcodes no such decision.

Skipping records the issue with no Pipeline and the skipped label: nothing runs on it, Triage does not look at it again, and a User or a Manager can assign a Pipeline later. After a Pipeline is assigned, only a User in the UI or a Manager changes it; editing labels on the Forge does not.

Issues that a Coordinator, a planner or a Manager creates are created on the Forge through MCP, relayed by the Outpost to the Factory, or through the UI API, and the Factory creates them with the Project's token, with their Pipeline recorded from the start.

## Merge requests and dependencies

The Factory opens an issue's merge request itself: when a poll finds the issue's branch on the Forge with no merge request from it, the Factory opens one as a draft, titled from the issue, linking it and showing the visible id of [ADR 0015](../adr/forges.md#adr-0015), so CI runs from the first push. When the development Step is marked done, the Factory marks the merge request ready for review. A branch has one open merge request, so the Factory never opens a second.

Dependencies between issues may be imported from a Forge once, when the Factory first records an issue; after that the Factory's store is the source of truth. The Factory exports them to a Forge for information only, as it does labels, and never acts on what a Forge holds afterwards. Where a Forge cannot hold them, the Wait for another issue still works from the Factory's own record, and the inability is a Failure that can be suppressed ([events](../events/failures.md)).

## Steps and Roles

Each Step of a Pipeline is for one Role, and Jobs work on it one after another. A development and review cycle is a development Step and a review Step: the review Step sends the work back to the development Step as often as needed, and each visit starts a new Job, with more to follow within the visit, that resumes that Role's Session. A Step with no Agent in it is still a Step: merge is a Step for the merger Role, and a clean merge can be a Job done mechanically.

## Guarded paths

Before it merges, the Factory checks the merge request's changes against the Project's guarded paths: by default these are:

- The CI configuration of its Forge's kind (`.github/workflows/`, `.gitlab-ci.yml`, `.forgejo/workflows/`, `.gitea/workflows/`).
- The wrq configuration (`.wrq.toml`, at any depth) that defines the jobs of Evidence.
- `.jidoka/`, which holds the Project's settings.
- The configuration files of mise, at any depth, which every Host honours ([ADR 0011](../adr/agents.md#adr-0011)).
- What the CI configuration includes, such as `.github/actions/`.

A Project adds its own paths to these defaults.

The list, the required jobs, and all `.jidoka/` configuration (Pipelines, Strategies, Brief sections, skills, and cleanup commands) are read from the default branch (by the Factory from the Forge, and by the Outpost from its Mirror), never from an issue's Worktree, so a merge request cannot change them for itself before human approval and merge.

What a required wrq job runs, such as a justfile, CI scripts or an image, is the Project's to add, since the Factory cannot read it from a job; until the Project does, Evidence is only as strong as those files.

Agents may change those files, but a merge request that does waits at the merge Step on a Handoff to the human Inbox naming the paths, and is merged only when a person or their Manager approves it with the approval action of the UI or MCP, which names the head commit it covers and lapses when the branch changes.

Code an Agent pushes still runs in CI on its branch, with what secrets the repository gives that branch; the Forge's protected environments are what limit them.
