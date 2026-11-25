# Jidoka

Jidoka (自働化): automation with a human touch. The machine runs by itself and stops the line when it finds a problem, so a person is called only when it matters.

How these terms behave is in [`docs/`](./docs): [events](./docs/events.md), [work](./docs/work.md), [access](./docs/access.md).

## Language

**Forge**:
A service that hosts repositories, issues, merge requests and accounts (GitHub, GitLab, Forgejo, Gitea). It is the source of truth for a Project's issues and merge requests; jidoka tracks it and never replaces it.
_Avoid_: platform, git host, provider, remote

**User**:
A person invited to the Factory, or named a Factory admin, who signs in with a passkey registered after a first sign-in with their Forge account. What a User may do in a Project is their Access there.
_Avoid_: operator, member, account

**Sign-in**:
A person's signed-in browser: what the cookie of the UI API names, made by a Forge sign-in or a passkey, until it expires, is ended, or the passkeys of its User are dropped.
_Avoid_: session (that is an Agent's conversation), login, token

**Access**:
What a User may do in one Project: read, write or admin.
_Avoid_: role (that is a Step's), permission, membership

**Factory admin**:
A User who invites people to the Factory.
_Avoid_: superuser, root

**Factory**:
The running jidoka program. It tracks Forge issues and merge requests, organizes the work of Agents and shows Users the state of it.
_Avoid_: daemon, backend, server

**Project**:
One Forge repository that a User has adopted into the Factory.
_Avoid_: repo (for the adopted whole), workspace

**Job**:
A stretch of work on an issue (or a merge request that has none) by one Role, done by an Agent run by an Outpost, mechanically, or by a person or their Manager, until the work stops for any reason: it finished, hit a Decision request, made a Handoff, crashed or went silent.
_Avoid_: round, run, task, work item, assignment

**Pipeline**:
The Steps an issue goes through and the routes between them, for example plan, then development and review, then merge. A Step can be optional, such as a UI review that runs only when the Coordinator decides the UI changed.
_Avoid_: workflow, flow, process

**Step**:
A position in a Pipeline, for one Role. Each time the Pipeline reaches a Step, that visit is marked done with an outcome, and several Jobs may work on one visit.
_Avoid_: stage, phase

**Course**:
An issue's passage through its Pipeline: where it stands (at a Step, waiting for the Coordinator to decide an optional Step, or complete) and the visits marked done so far, each with its outcome.
_Avoid_: run, pipeline run, journey, instance

**Triage**:
The Role whose Job chooses the Pipeline of an issue the Factory has no record of.
_Avoid_: sorting, intake

**Role**:
The part played on an issue, in a Step or, for Triage, before it has a Pipeline, by an Agent, mechanically, or by a person or their Manager (developer, reviewer, UI reviewer, planner, merger, Triage, Coordinator, ...). A Worker has the Role of its Job; the Coordinator has a Role of its own, for its Project, and no Job.
_Avoid_: job kind, persona, type

**Agent**:
A running coding agent. Its program is its Agent kind: Claude Code, Codex or Pi.
_Avoid_: bot, process

**Coordinator**:
The Agent that keeps the Pipelines of one Project moving: it gets Agents that cannot proceed moving again and decides optional Steps.
_Avoid_: orchestrator, main agent

**Manager**:
An Agent a User runs, acting as that User, to work with the Factory without the UI.
_Avoid_: bot, admin

**Authorization**:
The approval, by the owner of an Outpost on the Factory's consent page with a tap of their passkey, of the Manager that acts for them through that Outpost: it names the Projects the Manager may act on and how long it lasts, and the owner may end it before its time. The Manager has exactly the Access of the owner who approved it.
_Avoid_: grant (that is an Access of a User on a Project), login, token

**Outpost**:
A program a User runs that connects out to the Factory and provides one or more Hosts, running and driving the Agents on them. The User who registered it is its owner.
_Avoid_: relay, gateway, runner, daemon

**Host**:
A machine Agents run on, provided by an Outpost, with a number of slots, one per Worker it can hold. A Host that has a fault takes no new work of a Role past that Role's fast threshold, counted from the fault, and past its slow threshold the Workers of the Role on it are replaced on another Host that has room.
_Avoid_: server, box, node

**Brief**:
The text an Agent starts with for its Role, built from Brief sections.
_Avoid_: prompt, system prompt, instructions

**Brief section**:
One part of a Brief. The Factory supplies some Brief sections for every Role; the others are configurable.
_Avoid_: section, block, chunk

**Command**:
An instruction that the Factory records when it decides it and carries to an Outpost, which applies it only after the Factory grants it a claim.
_Avoid_: order, task

**Worker**:
The binding of an Agent to a slot on a Host, a terminal window, for an issue and a Role, using a Worktree; the Coordinator's is for its Project. Restarting the Agent in its window keeps the Worker; a later visit of a Step is a new Worker. One Worker at a time is the current one for its issue and Role (the Coordinator's, for its Project); a Worker that a replacement made not current is superseded. It ends when the Factory closes the Agent, and the slot is released for other Workers.
_Avoid_: subagent, child, agent (for the binding)

**Run**:
One invocation of a Worker's Agent, from the Outpost starting its program to that program ending. A Worker has a Run at a time, and restarting the Agent in its window starts a new Run of the same Worker. The Agent's bearer lasts one Run.
_Avoid_: session (that is the conversation), job, execution

**Worktree**:
A working copy of a Project's repository on one Host, belonging to the issue and Role it serves, or, for the Coordinator, to its Project.
_Avoid_: checkout, workspace

**Leftovers**:
Whatever a Worker left in a Worktree that is not committed and pushed.
_Avoid_: debris, orphans

**Session**:
An Agent's conversation history. A Session belongs to the issue it works on and to a Role there (or to the Roles configured to share it); the Coordinator's belongs to its Project.
_Avoid_: thread, chat, agent (that is what holds it)

**Wait**:
A stretch in which an issue whose Pipeline is in progress is not being worked. It names what it waited for (a Decision request, a Failure, CI, another issue, a Host) or its reason is unknown. The time of an issue with a Pipeline in progress is its Jobs and its Waits, and nothing else.
_Avoid_: idle, pause, blocked

**Inbox**:
Where Messages are found. Each Project has one human Inbox, shared by its people; each Outpost has one for the faults of its Hosts and of itself; an Agent run by an Outpost has one of its own, which belongs to its issue and Role (the Coordinator's, to its Project) and outlives its Workers.
_Avoid_: notifications, queue

### Events and failures

**Event**:
A recorded change to something the Factory tracks, about one subject: what, why, when.
_Avoid_: activity, log entry

**Failure**:
A fault in the machinery, not the work (hardware, network, a service, a crashed or silent Agent), with one subject (a Host, an Outpost, a Forge, a Worker, the Coordinator's included, ..., or one of these as seen by one Project), tracked as a single record however many Events report it. A Failure is a state visible to everyone who can see what it affects; Messages about it are attached to it and hide when it is resolved.
_Avoid_: incident, error

### Messages

**Message**:
What is delivered to an Inbox. It has a type, so that the UI can show it appropriately and a Manager can understand it.
_Avoid_: notification, ticket

**Decision request**:
A Message type: something cannot move forward without a decision or data, sent to the Coordinator by an Agent, an Outpost or the Factory.
_Avoid_: hurdle, stop, blocker, stuck

**Handoff**:
A Message type: an Agent hands the work to someone who has to look, a person or their Manager, for a Step the Coordinator can do nothing about by design, such as a UI or docs review, or because it clearly cannot decide. It goes to the human Inbox.
_Avoid_: approval, ask

**Escalation**:
A Message type: the Coordinator, unable to resolve a Decision request, passes it to a person with the original Message attached. It goes to the human Inbox.
_Avoid_: question, ask

**Reply**:
A Message type: the answer to a Decision request that an Agent sent, delivered to the Agent's Inbox. It needs no answer. (The first reply to any Message closes it; that is a reply, not a Reply.)
_Avoid_: response, answer message

**Notice**:
A Message type: the Coordinator tells a person a decision it made that really matters. It needs no answer.
_Avoid_: notification, report

**Alert**:
A Message type: the Factory tells an Inbox about a Failure, attached to it. It hides when the Failure is resolved, read or not.
_Avoid_: notification, warning
