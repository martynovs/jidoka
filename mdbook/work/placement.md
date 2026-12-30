# Who performs a Job

The Factory delegates every Job done by an Agent to an Outpost, and a mechanical Job too, unless it writes to a Forge, such as a clean merge, which is the Factory's own ([ADR 0016](../adr/forges.md#adr-0016)); a Job done by a person or their Manager is theirs.

A mechanical Job takes no Worker slot. If the Forge reports a merge conflict, the Factory [asks the Coordinator for a decision](../events/handling.md#requests-from-the-factory). It does not start an Agent to resolve the conflict.

## Host selection

An Outpost provides Hosts, and the Agents and models available on them, with the capacity of each Host, only for the Projects it lists: it may not hold access to some Forges or repositories.

A Project configures every Role, the Coordinator's included: which of those Hosts, Agents and models are eligible and which are preferred, whether the Role is `read_only`, and its Brief and skills.

A `read_only` Role (such as Triage, reviewers, or planners) is enforced by the Outpost per Agent kind at the driver level (no shell, no file writes, reads jailed to the Worktree with symlinks resolved), wraps fetched Forge text in keyed fence delimiters, and taint-marks outputs passed to the Coordinator or downstream Roles.

The Factory decides where to place a Job from these preferences and from availability, and has an Outpost start a Coordinator for each Project the same way as any other Agent; if the Coordinator's Host fails, it is started on another eligible Host. An issue whose next Job no eligible Host has room for (whether all slots are full or an Outpost reports live Host pressure on available RAM, free disk, or CPU load, which holds back new placements without closing running Workers) is in a Wait that names the Host.

## Independent review

A Role that reviews work is independent of the Role that did it. It never shares that Role's Session, and its Brief carries none of that Role's reports or reasoning: it is told where the issue, the branch and its diff from the base, the results of checks and its own earlier Findings are, and reads them through the tools of its Role.

When a reviewer Step visit finishes, the Factory records `last_reviewed_head` (and `base_head` if rebased) so that when the same reviewer Session resumes for a revisit, it receives that SHA and runs `git diff <last_reviewed_head>..HEAD` or `git range-diff` directly in its Worktree instead of re-reading the entire branch diff.

The Brief of the Role whose work is reviewed says so, so that what a reviewer should find is visible in the code, the tests and the docs. A Project may also require a reviewing Role to run on another Agent kind or model than the Role it reviews.

## Strategies and Subscriptions

Which Agent kinds, models, effort levels and Subscriptions go to which Roles of a Pipeline is a Strategy, a named rule set in the configuration layers, such as development on Codex, review on Claude Code and evaluation on Pi, or ordered candidates that switch automatically across Agent kinds, models and Subscriptions as demand and quota headroom change; it can require a Role to differ from another in Agent kind, model or both.

Outposts advertise the `(Host, Agent kind, model, Subscription)` capabilities they can run together with real quota reports per Subscription (such as `agy usage --json`), which the Factory keeps shared across all Hosts and compatible Agent kinds.

When a Subscription approaches its configured threshold or enters cooldown, the Factory skips it for new Jobs and selects the next eligible candidate without faulting any Host; an issue whose next Job no eligible Host or Subscription can run under its Strategy is in a Wait, naming the earliest reset time when waiting on quota. Each issue records the Strategy it ran under, so retrospectives can compare Strategies by Findings, Usage and time.

## Jobs performed by people

A person can perform a Job too, directly or through their Manager: a Step such as a UI review has a Job by an Agent (preparing screenshots), then a Job performed by the person, which runs from the Handoff until they or their Manager mark the Step done with an outcome. The Factory tracks the overall time of that Job, not when the person began looking, so the time and outcomes of people's work are tracked like an Agent's.

## Worker slots and timeouts

The capacity of a Host is its slots: each Worker holds one, the Coordinator's included, from the placement of its Agent until the Factory closes the Agent, and the slot is then released for other Workers.

The Factory closes an Agent when it is done, when it is superseded (a superseded Worker has ended for the Factory at once, its slot released for placement, and its Outpost learns it when it reconciles and stops the Agent (no Command is sent, because the old Worker's Commands are voided)), or when it times out waiting: an Agent that has sent a Decision request keeps its slot for a timeout, to spare the friction of stopping and starting, and is then closed and its slot released as soon as possible.

An Agent that sent a Handoff has finished its work and is closed. The Coordinator's Worker is closed only when it is replaced or its Host fails, never for being done or for waiting, and an Inbox Message reaches it while it runs.

The timeout is configured per Role in the [configuration layers](./briefs.md#configuration-layers). A reply after the timeout starts a new Worker that resumes the Session, queued for capacity if needed; a reply within it starts a new Job on the same Worker.
