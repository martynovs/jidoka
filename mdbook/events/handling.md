# Handling Events

The Factory handles by itself only what is mechanical: having the Outpost close an Agent that is done and releasing its slot, a Failure whose cause it sees has cleared (a Forge back up), the tracking of Worktrees and branches, a periodic read-only stranded-Course check that emits an Alert if any active Course has neither a live Job nor a valid typed Wait (or Waits on a Host while an eligible Host has room), and the first [responses to silence](./recovery.md#an-agent-that-stops-working).

## Work on a Host

The Outpost carries out any action on a Host: cleanup of Worktrees and branches (done as the Agents' user, since the Outpost runs `git` only in its own Mirror), asking an Agent for a report, restarting an Agent.

A Worktree is cleaned up as soon as it is clean, to prevent disk pressure: when no Worker is bound to it and everything in it is committed and pushed to the Forge, nothing there needs keeping. Leftovers, whatever a Worker left in a Worktree that is not committed and pushed, go to the Coordinator of its Project to keep or discard.

## Coordinator decisions

A Decision request goes to the Inbox of the Project's Coordinator, which resolves it, or sends the human Inbox an Escalation with the original Message attached. When it decides something that really matters it sends a Notice to the human Inbox instead; when it is unsure it escalates.

The Factory itself sends the Coordinator a Decision request for:

- An optional Step to decide.
- Leftovers in a Worktree.
- An issue the merge Step has sent back as many times as its Role allows.
- A blocking Finding disputed up to its limit or whose Step is not run again.
- A required check that has not reported within the wait.

The Factory or the Outpost that did a mechanical Job sends one when it cannot finish.

A Failure is never escalated: it is already a state visible to the people and Managers it affects, shown in the UI. The other Events are only recorded.

## Handoffs

A Handoff goes straight to the Project's human Inbox, because the Brief already decided a person is needed, or the Factory knows it (a guarded path, a setting the Project has not selected, a `checks_awaiting_approval` check suite on the Forge, or a post-merge human-only action declared with `why_only_human`), and the Coordinator does not decide it. An Agent that sent it has finished its work.

## The human Inbox

A Project has a single human Inbox. Every User with at least read Access can read it, and each reader filters what it sees: a Manager working on one issue reads only the Messages about that issue and the issues and merge requests attached to it; a Manager working on the UI reads the Messages of the UI design Pipeline and the UI reviewer Role.

A Message therefore carries, where it has one, the issue it is about and the Pipeline and Role involved, and refers to the Decision requests, Failures or Handoffs it is about.

The UI and Managers flag or re-validate open Escalations and Handoffs whose Forge issue or merge request state moved since creation, render choices unselected with any recommendation marked, and offer a guided one-at-a-time clearing mode in priority order.

## Replies and decisions

A User with write or admin Access, or their Manager, may send follow-up replies on an open Escalation or Handoff to clarify or steer the Coordinator or Agent without closing the Message; only an explicit decision action closes an Escalation or Handoff (bound to the exact head commit whenever branch state matters). The Coordinator answers the Decision requests sent to it, and its first reply closes a Decision request.

### Requests from Agents and Outposts

The reply to a Decision request an Agent sent, or to its Escalation, is delivered to that Agent's Inbox: an Agent still within its wait timeout reads it at once, otherwise a new Worker resumes the Session to read it. The Wait ends.

A Decision request the Outpost sent for an Agent that waits at a terminal prompt is answered by the Outpost typing the reply into that terminal; for an Agent that has exited, a new Worker resumes the Session with the reply.

The reply to the Decision request that follows the Outpost's refusal limit starts the count again.

### Requests from the Factory

A Decision request the Factory sent has no Agent to deliver to. Its answer, from the Coordinator or from a person after an Escalation, is an action on the Factory through MCP or the UI API:

- **Optional Step:** run it or skip it.
- **Leftovers:** keep or discard them. The Outpost carries this out.
- **Issue sent back as often as allowed:** allow more returns (the count starts again) or drop the issue.
- **Disputed Finding:** close it as disputed or keep it open and send the issue back to the developer. Either starts the count again.
- **Finding whose Step is not run again:** close it.
- **Check that has not reported:** wait again or send the issue back to the development Step.
- **Merge conflict:** resolve the conflict, then reply `retry` to recheck the same head. Any other reply leaves the merge on hold for manual reconciliation. A new head invalidates the old request.

### Handoffs and Alerts

A Handoff the Factory sent has no Agent that finished: one for a change to a guarded path is answered by the approval action of the UI or MCP, which covers the head commit it names and lapses when the branch changes; one for a merge method or a repair mode a Project has not selected is answered by selecting it.

A Handoff the Factory sent closes only by that action: the Factory refuses a plain reply to it and says which action closes it.

A Handoff is answered by marking its Step done with an outcome. A Handoff with no Step (a Triage Agent proposing to drop an issue) is answered by the person's decision: drop it, assign a Pipeline, or skip it.

An Alert is answered by no one: it hides with its Failure.

## Managers

A Manager has no Inbox of its own: it reads the human Inbox, acts as its User, and the Factory records the Manager next to the User on every action it takes.
