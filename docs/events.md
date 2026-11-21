# How Events are handled

The terms are in [`CONTEXT.md`](../CONTEXT.md). This is what happens to an Event.

## Who reports

- An Agent sends the Messages only it can: a Decision request (to the Coordinator's Inbox) or a Handoff (to the human Inbox), through the Factory (transport in [access](./access.md)). The sending is recorded as an Event.
- An Outpost reports the Events it observes in its Agents (a crash, an exit without done, a CI result, waiting for human input in any form) and the faults of its Hosts (disk full, network lost). Each Agent kind is integrated by its Outpost, which decides what it can observe; the Factory sees only the Events that arrive, each with a timestamp. The Factory itself notices a Forge it cannot reach, an Outpost that stopped connecting, and an Agent that went silent.
- Event types include: working, done, exited, Message sent, CI result, waiting for human input, crash, disk full, network lost, Forge unreachable, Outpost disconnected. A Failure is not an Event but the record of one fault: the Events that report it, or the Factory opening it itself, as it does for silence.
- A UI review is a Handoff by design: the Coordinator can do nothing with it, so it goes to the human Inbox, where a person or their Manager has to look. An Agent waiting for human input that it did not plan for is a Decision request, which the Outpost sends on the Agent's behalf when it observes the wait; the Coordinator tries to resolve it first. So is an Agent that exits cleanly without having said it is done and without having sent a Message: the Outpost sends the Decision request. An exit after a Decision request or a Handoff is not that. A crash and silence are Failures, not Decision requests.

## Who handles

- The Factory handles by itself only what is mechanical: having the Outpost close an Agent that is done and releasing its slot, a Failure whose cause it sees has cleared (a Forge back up), the tracking of Worktrees and branches, and the first responses to silence below. The Outpost carries out any action on a Host: cleanup of Worktrees and branches, asking an Agent for a report, restarting an Agent. A Worktree is cleaned up as soon as it is clean, to prevent disk pressure: when no Worker is bound to it and everything in it is committed and pushed to the Forge, nothing there needs keeping. Leftovers, whatever a Worker left in a Worktree that is not committed and pushed, go to the Coordinator of its Project to keep or discard.
- A Decision request goes to the Inbox of the Project's Coordinator, which resolves it, or sends the human Inbox an Escalation with the original Message attached. When it decides something that really matters it sends a Notice to the human Inbox instead; when it is unsure it escalates. The Factory itself sends the Coordinator a Decision request for an optional Step to decide and for leftovers in a Worktree, and the Outpost sends one when a mechanical Job cannot finish. A Failure is never escalated: it is already a state visible to the people and Managers it affects, shown in the UI. The other Events are only recorded.
- A Handoff goes straight to the Project's human Inbox, because the Brief already decided a person is needed, and the Coordinator does not decide it. The Agent that sent it has finished its work.
- A Project has a single human Inbox. Every User with at least read Access can read it, and each reader filters what it sees: a Manager working on one issue reads only the Messages about that issue and the issues and merge requests attached to it; a Manager working on the UI reads the Messages of the UI design Pipeline and the UI reviewer Role. A Message therefore carries, where it has one, the issue it is about and the Pipeline and Role involved, and refers to the Decision requests, Failures or Handoffs it is about.
- A User with write or admin Access, or their Manager, answers a Message by replying to it; the first reply closes it.
  - The reply to a Decision request an Agent sent, or to its Escalation, is delivered to that Agent's Inbox: an Agent still within its wait timeout reads it at once, otherwise a new Worker resumes the Session to read it. The Wait ends.
  - A Decision request the Outpost sent for an Agent that waits at a terminal prompt is answered by the Outpost typing the reply into that terminal; for an Agent that has exited, a new Worker resumes the Session with the reply.
  - A Decision request the Factory sent has no Agent to deliver to. Its answer, from the Coordinator or from a person after an Escalation, is an action on the Factory through MCP: running or not running an optional Step, keeping or discarding leftovers, or starting an Agent Job for a mechanical Job that could not finish, which the Outpost carries out.
  - A Handoff is answered by marking its Step done with an outcome. A Handoff with no Step (a Triage Agent proposing to drop an issue) is answered by the person's decision: drop it, assign a Pipeline, or skip it.
  - An Alert is answered by no one: it hides with its Failure.
- A Manager has no Inbox of its own: it reads the human Inbox, acts as its User, and the Factory records the Manager next to the User on every action it takes.

## Failures

- Events of one fault kind on one subject join the one open Failure (many Agents on a Host out of disk: many Events, one Failure). Two Hosts are two Failures, and a crash and a silence of one Worker are two. A resolved Failure stays closed; a later Event starts a new one.
- A Failure is a state visible to everyone who can see what it affects, and the UI shows it. The Factory attaches Alerts to it in the Inboxes concerned; when the Failure is resolved they hide, read or not.
- A Failure of a Host or an Outpost belongs to no Project, so its Alert goes to the Outpost's Inbox, which the Outpost's owner and the Factory admins can read and act on. The Coordinator of each Project with a Worker or Worktree on that Host receives an Alert too, which only informs it; any keep or discard decision comes as a Decision request for leftovers once the Host is back. No Coordinator takes the Failure over.
- A Failure of a Forge belongs to no Project either: its Alert goes to the human Inbox and the Coordinator's Inbox of each Project on that Forge, there being no Inbox that belongs to no Project.
- A Failure of a Host, an Outpost or a Forge is resolved when the Factory sees the cause clear. A Failure of a Worker, the Coordinator's included, is resolved when it sends a working Event again or is replaced. Restarting a Host, an Outpost or a service is done by a system outside jidoka.

## An Agent that stops working

When an Agent stops working with no Event that explains it, the issue is in a Wait of unknown reason.

- The Factory is the only detector. Silence is no working Event for longer than the Role's silence limit, and it is a Failure the Factory opens, not an Event type. The limit, how many times to ask and how long to wait for a reply before restarting are configured per Role in the layers described in [work](./work.md#configuration-and-briefs), the Coordinator's Role having its own.
- The Wait now names the Failure, which is visible to the Coordinator, to the Users and to their Managers. A Failure of a Worker other than the Coordinator's gets an Alert in the Coordinator's Inbox and in the human Inbox; a Failure of the Coordinator's Worker, which cannot act on its own, gets one in the human Inbox only.
- The Factory has the Outpost ask the Agent for a report, a short status sent back through MCP that is defined in the fixed Brief sections, so every Role answers the same way. With no reply the Outpost restarts the Agent. A crash follows the same responses from the restart on. When the configured asks and restarts are used up, the Failure stays open and visible, with its Alerts, for people to act on: a person or their Manager replaces the Worker or closes the Failure through the UI or MCP. An Agent within its wait timeout after a Decision request or a Handoff is not silent.
- A Coordinator is silent when its Inbox goes unanswered past its limit, and it follows the same responses with the Coordinator as the Failure's subject, since no Coordinator is above it.

## A Host or an Outpost that fails

- Either the Outpost reports it, or it stops connecting past the Outpost timeout, which the Factory's deployment configuration sets. Either way the Factory has an Outpost start another Worker for each affected issue on another eligible Host, following the Session rule in [work](./work.md), and does the same for a Coordinator on that Host.
- The silence of the old Workers opens no Failure of their own and starts no response to silence: it belongs to the Host or Outpost Failure.
- A replacement supersedes the old Worker: the Factory refuses any report or Message from a superseded one. When the old Outpost reconnects the Factory tells it to stop the superseded Workers; what they hold unpushed is treated as leftovers. The replacement starts from the branch as pushed on the Forge.

## Time

Traceability is required to improve Pipelines: an issue's time is its Jobs and its Waits, each Wait naming what it waited for, so every part of it can be measured and attributed. That is also why the Factory wants as many Events as the Outposts can observe, such as CI runs however they were started (CLI, MCP or API) and a wait for human input in any form: a terminal question, an opened web UI, a Message to an Inbox.

An Agent's Job ends at the last working Event the Outpost reported, not when the Factory notices the trouble, so a crash or silence is not counted as work. The Wait that follows includes the delay in noticing it. A person's Job runs from the Handoff until they or their Manager mark the Step done.
