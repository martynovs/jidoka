# Glossary

Jidoka (自働化): automation with a human touch. The machine runs by itself and stops the line when it finds a problem, so a person is called only when it matters.

See how these terms apply to [Events](./events.md), [work](./work.md) and [Access](./access.md).

## Core terms

### Forge

A service that hosts repositories, issues, merge requests and accounts (GitHub, GitLab, Forgejo, Gitea). It is the source of truth for a Project's issues and merge requests; jidoka tracks it and never replaces it.

_Avoid_: platform, git host, provider, remote

### User

A person invited to the Factory, or named a Factory admin, who signs in with a passkey registered after a first sign-in with their Forge account. What a User may do in a Project is their Access there.

_Avoid_: operator, member, account

### Sign-in

A person's signed-in browser: what the cookie of the UI API names, made by a Forge sign-in or a passkey, until it expires, is ended, or the passkeys of its User are dropped.

_Avoid_: session (that is an Agent's conversation), login, token

### Access

What a User may do in one Project: read, write or admin.

_Avoid_: role (that is a Step's), permission, membership

### Factory admin

A User who invites people to the Factory.

_Avoid_: superuser, root

### Factory

The running jidoka program. It tracks Forge issues and merge requests, organizes the work of Agents and shows Users the state of it.

_Avoid_: daemon, backend, server

### Project

One Forge repository that a User has adopted into the Factory.

_Avoid_: repo (for the adopted whole), workspace

### Job

A stretch of work on an issue (or a merge request that has none) by one Role, done by an Agent run by an Outpost, mechanically, or by a person or their Manager, until the work stops, which always has a Cause: it finished, hit a Decision request, made a Handoff, crashed or went silent, or one of the other endings of a Job.

_Avoid_: round, run, task, work item, assignment

### Pipeline

The Steps an issue goes through and the routes between them, for example plan, then development and review, then merge. A Step can be optional, such as a UI review that runs only when the Coordinator decides the UI changed.

_Avoid_: workflow, flow, process

### Step

A position in a Pipeline, for one Role. Each time the Pipeline reaches a Step, that visit is marked done with an outcome, and several Jobs may work on one visit.

_Avoid_: stage, phase

### Finding

One problem an Agent reports about the work when it marks its Step done: its categories (the kinds of problem, such as security or a formal model), a severity, a place in the code, what is wrong and the fix it proposes. The Factory keeps it as data, and a Step that gates on Findings takes its outcome from them.

_Avoid_: issue (that is the Forge's), comment, remark

### wrq

The queue a Project's checks run on: one queue for container, TLA+ and Quint jobs, built for AI coding agents. It is an essential part of the Factory's integration, not an optional adapter: the Evidence, the metrics of wrq jobs and the retrospectives built on them depend on it. The Factory reaches it through its API, which records the commit, the content hash and the issue of each job.

_Avoid_: CI (that is the Forge's, in CI mode), runner, build server

### wrq job

One run of a named check on wrq, such as a Project's lint or test suite. It has an id, a result and a duration, and may wait in the queue before it runs. A Pipeline's Step names the ones it needs as Evidence, and an Agent's done names the ids of those it ran.

_Avoid_: job (that is a stretch of work on an issue), CI run, check (that is the Forge's; in the docs a failed check is the Forge's, and a job is a wrq job)

### Content hash

The id of the tree a wrq job ran on, as `git` would write it (untracked files in, ignored files out), which Evidence is compared with the tree at the head of the issue's branch on.

_Avoid_: checksum, commit (a rebase leaves the tree unchanged and the hash with it)

### Evidence

The ids of the wrq jobs that an Agent's done names to show its work passed, where its Step needs them. The Factory verifies each against wrq's API, including that the tree the job ran on is the tree at the head of the issue's branch, and refuses a done whose Evidence is missing or does not hold.

_Avoid_: Receipt (the working name), proof, report (that is the Agent's whole done), log

### CI mode

A Project's choice of where CI must pass before an issue's merge: on the Forge, for the head to be merged (`forge`), or only on the default branch after it (`main`), the Agent's Evidence being the gate before.

_Avoid_: CI strategy (a Strategy places Agents on Roles), CI policy

### Repair mode

A Project's choice, in CI mode `main`, of what follows a check that fails on its default branch: a separate issue while other merges go on (`issue`), the same issue while other merges wait (`block`), or no issue, the issues that merge then rebasing and fixing it themselves (`rebase`). It is mandatory in CI mode `main`.

_Avoid_: merge strategy (git's word for an algorithm, and a Strategy places Agents on Roles), repair policy

### Intent

The record, made in the transaction that decides it, of a write to a Forge that is not safe to repeat (creating an issue, a comment or a merge request, and merging), with its visible id and where the object goes. The Factory looks on the Forge for the object before it sends, and again after an outcome it cannot know.

_Avoid_: pending write, Command (that is an Outpost's)

### Visible id

The short id of an Intent, such as `ji:D34F2C`, shown in plain sight in the text of what the Factory writes to a Forge, so that it is found again, by a person too. It is never hidden.

_Avoid_: marker, hidden id, tag

### Status comment

The one comment the Factory keeps on an issue's merge request and rewrites when its state changes: the current Step and its last outcome, the open Findings, why a merge waits, and a link to the issue in the Factory UI.

_Avoid_: bot comment, summary

### Guarded path

A path of a Project's repository, by default its CI configuration, its wrq configuration, `.jidoka/`, the configuration of mise and what its CI configuration includes, that an Agent may change but whose change the Factory merges only once a person or their Manager approves it for the head commit it covers.

_Avoid_: protected path (a protected branch is the Forge's), sensitive file

### Course

An issue's passage through its Pipeline: where it stands (at a Step, waiting for the Coordinator to decide an optional Step, or complete) and the visits marked done so far, each with its outcome.

_Avoid_: run, pipeline run, journey, instance

### Triage

The Role whose Job chooses the Pipeline of an issue the Factory has no record of.

_Avoid_: sorting, intake

### Role

The part played on an issue, in a Step or, for Triage, before it has a Pipeline, by an Agent, mechanically, or by a person or their Manager (developer, reviewer, UI reviewer, planner, merger, Triage, Coordinator, ...). A Worker has the Role of its Job; the Coordinator has a Role of its own, for its Project, and no Job.

_Avoid_: job kind, persona, type

### Agent

A running coding agent. Its program is its Agent kind: Claude Code, Codex, Pi, Antigravity (`agy`), OpenCode or Freehand.

_Avoid_: bot, process

### Agent pin

The Factory's choice of one exact program version and its mise tool for an Agent kind. A Project chooses which kinds to use, not which versions an Outpost installs.

_Avoid_: default version, Project pin

### Coordinator

The Agent that keeps the Pipelines of one Project moving: it gets Agents that cannot proceed moving again and decides optional Steps.

_Avoid_: orchestrator, main agent

### Manager

An Agent a User runs, acting as that User, to work with the Factory without the UI.

_Avoid_: bot, admin

### Authorization

The approval, by the owner of an Outpost on the Factory's consent page with a tap of their passkey, of the Manager that acts for them through that Outpost: it names the Projects the Manager may act on and how long it lasts, and the owner may end it before its time. The Manager has exactly the Access of the owner who approved it.

_Avoid_: grant (that is an Access of a User on a Project), login, token

### Outpost

A program a User runs that connects out to the Factory and provides zero or more Hosts on its own machine, running and driving the Agents on them; one with none carries only a Manager's calls, such as the one a Manager uses. The User who registered it is its owner.

_Avoid_: relay, gateway, runner, daemon

### Forge key

The SSH key an Outpost makes for each Project it serves: the Factory registers its public half on the repository as a deploy key that may push, and only the Outpost holds the private half, with which it pushes for its Agents.

_Avoid_: credential (a Forge's token is the Factory's), SSH key

### Clone

A Project's repository as an Agent works in it: made by the user of the Agents on its machine, with Worktrees of it, no remote and no Forge credential. It is not the Mirror, and a Worktree is one working tree of it.

_Avoid_: checkout (that is a Worktree), copy

### Mirror

The bare repository of a Project that an Outpost keeps for itself, owned by its own user: it fetches from the Forge into it and pushes from it with its Forge key, and exchanges commits with its Agents only as bundles.

_Avoid_: relay, clone (that is an Agent's), remote

### Enrolment code

A one-time secret that a User makes in the Factory UI and gives to a new Outpost, which presents it once to register itself, under that User, as an Outpost. It expires, is kept by the Factory only as a hash, and gives nothing else.

_Avoid_: token, invitation (that is a User's), pairing code, password

### Host

A named share of the machine of an Outpost that Agents run on, with a directory for their Worktrees and a number of slots, one per Worker it can hold. A Host that has a fault takes no new work of a Role past that Role's fast threshold, counted from the fault, and past its slow threshold the Workers of the Role on it are replaced on another Host that has room.

_Avoid_: server, box, node

### Brief

The text an Agent starts with for its Role, built from Brief sections. It holds the Factory's and the Project's own instructions, the ids and means of reading what the Agent works on, and a bounded, untrusted-fenced copy of the Forge issue body when available so Agents on private repositories need no Forge credentials.

_Avoid_: prompt, system prompt, instructions

### Brief section

One part of a Brief. The Factory supplies some Brief sections for every Role; the others are configurable.

_Avoid_: section, block, chunk

### Command

An instruction that the Factory records when it decides it and carries to an Outpost, which applies it only after the Factory grants it a claim.

_Avoid_: order, task

### Worker

The binding of an Agent to a slot on a Host, a terminal window, for an issue and a Role, using a Worktree; the Coordinator's is for its Project. Restarting the Agent in its window keeps the Worker; a later visit of a Step is a new Worker. One Worker at a time is the current one for its issue and Role (the Coordinator's, for its Project); a Worker that a replacement made not current is superseded. It ends when the Factory closes the Agent, and the slot is released for other Workers.

_Avoid_: subagent, child, agent (for the binding)

### Preparation

The bounded Wait before a Run in which a claimed Worker gets its Project tools and the Outpost checks that the Agent may still start. An open terminal alone does not end this Wait.

_Avoid_: Run, Agent silence

### Run

One invocation of a Worker's Agent, from the Outpost starting its program to that program ending. A Worker has a Run at a time, and restarting the Agent in its window starts a new Run of the same Worker. The Agent's bearer lasts one Run.

_Avoid_: session (that is the conversation), job, execution

### Strategy

A named rule set that assigns Agent kinds, models, effort levels and Subscriptions to the Roles of a Pipeline, such as a reviewer on another Agent kind than the developer, and switches new Jobs to another eligible combination as Subscription headroom or cooldowns change. A Project picks one for each of its Pipelines, and the Factory follows it when it places a Job.

_Avoid_: policy, profile, preset, assignment

### Subscription

A named credential and quota pool serving one or more models, which may be shared across multiple Hosts and compatible Agent kinds (for example `pi` routing to a Codex Subscription for Codex models and an `agy` Subscription for `agy` models). Its headroom and cooldowns come from real Agent or model-service quota reports rather than OpenTelemetry Usage estimates, and exhausting one shifts new Jobs to another eligible Subscription or enters a Wait without faulting any Host.

_Avoid_: plan, tier, license, billing account

### Telemetry

The record of what a Run did, as the Agent exports it over OpenTelemetry: its turns and tool calls and how long each took, and the text of what the Agent was told and said, but not what its tools read or the edits it made. No decision of the Factory reads it.

_Avoid_: logs, Events (an Event changes what the Factory tracks; Telemetry changes nothing)

### Usage

The tokens a Run consumed, as the Agent exports them over OpenTelemetry, accounted to the Run's Job. Usage the Agent did not export is unknown, with the reason, and never counted as zero.

_Avoid_: cost, spend, billing (they imply money, and a subscription login has none per token)

### Worktree

A working copy of a Project's repository on one Host, belonging to the issue and Role it serves, or, for the Coordinator, to its Project.

_Avoid_: checkout, workspace

### Leftovers

Whatever a Worker left in a Worktree that is not committed and pushed.

_Avoid_: debris, orphans

### Session

An Agent's conversation history. A Session belongs to the issue it works on and to a Role there (or to the Roles configured to share it); the Coordinator's belongs to its Project.

_Avoid_: thread, chat, agent (that is what holds it)

### Wait

A stretch in which an issue whose Pipeline is in progress is not being worked. It names what it waited for (a Decision request, a Failure, CI, another issue, a Host) or its reason is unknown. The time of an issue with a Pipeline in progress is its Jobs and its Waits, and nothing else.

_Avoid_: idle, pause, blocked

### Inbox

Where Messages are found. Each Project has one human Inbox, shared by its people; each Outpost has one for the faults of its Hosts and of itself; an Agent run by an Outpost has one of its own, which belongs to its issue and Role (the Coordinator's, to its Project) and outlives its Workers.

_Avoid_: notifications, queue

## Events and failures

### Event

A recorded change to something the Factory tracks, about one subject: what, why, when.

_Avoid_: activity, log entry

### Cause

The one reason, from a closed list, that a Job ended or a Failure opened, derived from typed Events and never from text. It says what follows, and the Factory refuses to record a Job end or a Failure without one.

_Avoid_: reason, status, error code

### Failure

A fault in the machinery, not the work (hardware, network, a service, a crashed or silent Agent), with one subject (a Host, an Outpost, a Forge, a Worker, the Coordinator's included, ..., or one of these as seen by one Project), tracked as a single record however many Events report it. A Failure is a state visible to everyone who can see what it affects; Messages about it are attached to it and hide when it is resolved.

_Avoid_: incident, error

## Messages

### Message

What is delivered to an Inbox. It has a type, so that the UI can show it appropriately and a Manager can understand it.

_Avoid_: notification, ticket

### Decision request

A Message type: something cannot move forward without a decision or data, sent to the Coordinator by an Agent, an Outpost or the Factory.

_Avoid_: hurdle, stop, blocker, stuck

### Handoff

A Message type: an Agent hands the work to someone who has to look, a person or their Manager, for a Step the Coordinator can do nothing about by design, such as a UI or docs review, or because it clearly cannot decide; the Factory sends one too, for a change to a guarded path or a setting a Project has not selected. It goes to the human Inbox.

_Avoid_: approval, ask

### Escalation

A Message type: the Coordinator, unable to resolve a Decision request, passes it to a person with the original Message attached. It goes to the human Inbox.

_Avoid_: question, ask

### Reply

A Message type: the answer to a Decision request that an Agent sent, or the Factory's refusal of its done with what is missing, delivered to the Agent's Inbox. It needs no answer. (A follow-up reply on an open Escalation or Handoff steers without closing it; an explicit decision action closes it.)

_Avoid_: response, answer message

### Input

A Message type: a comment a User with write Access made on the Forge, on the issue, on the merge request or on a place in its code, delivered to the Inbox of the Role whose Step the issue is at, or to the human and Coordinator's Inboxes when that Step has no Agent. The Agent decides whether it changes the plan or the code or only needs an answer, and must reply to it or route it to another Role. The thread it starts on the Forge (a thread is the Forge's, not an Agent's conversation) blocks the merge while it is open.

_Avoid_: feedback, review comment (that is the Forge's), Finding (that is what an Agent reports)

### Notice

A Message type: the Coordinator tells a person a decision it made that really matters. It needs no answer.

_Avoid_: notification, report

### Alert

A Message type: the Factory tells an Inbox about a Failure, attached to it. It hides when the Failure is resolved, read or not.

_Avoid_: notification, warning
