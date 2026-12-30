# Failures

Events of one fault kind on one subject join the one open Failure (many Agents on a Host out of disk: many Events, one Failure). Two Hosts are two Failures, and a crash and a silence of one Worker are two. A resolved Failure stays closed; a later Event starts a new one.

A Failure is a state visible to everyone who can see what it affects, and the UI shows it. The Factory attaches Alerts to it in the Inboxes concerned; when the Failure is resolved they hide, read or not.

## Where Alerts go

A Failure of a Host or an Outpost belongs to no Project, so its Alert goes to the Outpost's Inbox, which the Outpost's owner and the Factory admins can read and act on.

The Coordinator of each Project with a Worker or Worktree on that Host receives an Alert too, which only informs it; any keep or discard decision comes as a Decision request for leftovers once the Host is back. No Coordinator takes the Failure over.

A Forge that cannot do something the Factory wants to export, such as hold dependencies between issues, is a Failure whose subject is that Forge for one Project, found when the adapter probes the Forge, so two Projects on one Forge have two such Failures, and each is suppressed on its own. Its Alert goes to that Project's human Inbox and Coordinator's Inbox.

A Failure can be suppressed: it stays recorded and visible in the UI as suppressed, so nothing is lost, but it sends no Alerts and does not call attention to itself.

A Failure of a Forge's reachability belongs to no one Project: its Alert goes to the human Inbox and the Coordinator's Inbox of each Project on that Forge.

A Failure that names one Project's file, such as a mise configuration that cannot install a tool, also has its Alert in that Project's human Inbox and Coordinator's Inbox, besides the Outpost's, since only that Project can fix it.

## Resolution

A Failure of a Host, an Outpost or a Forge is resolved when the Factory sees the cause clear. A Failure of a Worker, the Coordinator's included, is resolved when it sends a working Event again, is replaced, or is closed by a person or their Manager. Restarting a Host, an Outpost or a service is done by a system outside jidoka.

## Responses by Failure kind

Each kind of Failure declares two things. First, the mechanical response the Factory or the Outpost makes by itself, with a bound, set per Role in the layers described in [work](../work/briefs.md) where it concerns a Worker. Second, the actions a person or their Manager can take once that bound is reached, or when there is no mechanical response. An action is offered only when the Factory would accept it at that moment. A Failure's kind comes only from the typed Event that opened it, never from the text of an error.

| Kind | Mechanical response | Actions for a person |
|---|---|---|
| a start that failed | start again with a growing delay, as many times as its Role allows | fix the configuration and start again, replace the Worker, close |
| silence | ask for a report, then restart, as many times as its Role allows | replace the Worker, close |
| a fault of a Host | no new work past the fast threshold, the Workers replaced past the slow one | none: it is resolved when the Host clears |
| a quiet link to an Outpost | the Workers replaced as for a fault of their Hosts | restart the Outpost, outside jidoka |
| a Forge that cannot be reached | keep polling | none: it is resolved when a poll is answered |
| a Forge whose SSH host key is not one the Project holds (the Forge is the subject, for the Project) | no push or fetch by SSH for the Project | confirm the new host key, or find out why it changed |
| a Forge that refuses a Project, or whose token cannot register a Forge key | none; a failed deletion of a Forge key is tried again at each poll | replace the Project's token |
| a Forge whose rules do not fit a Project (no rule on the default branch, no required checks, a signature rule on issue branches, a merge method it does not allow) | none | set the rule on the Forge, or suppress |
| a crash of a Worker's Agent | restart as for silence, as many times as its Role allows | replace the Worker, close |
| a `context_overflow` of a Worker's Agent | on the first occurrence, open a fresh Session (recorded with the Factory) pointing to the prior Session and branch state and redeliver unread Inbox Messages; open a Failure on a second consecutive overflow | replace the Worker, close |
| a `provider_auth_failed` (strictly from HTTP 401/403 and machine auth codes, never free text) | none (no mechanical restarts) | fix provider auth, then start again, replace the Worker, or close |
| a `provider_outage` (429/5xx/transient network) | back off without burning the Role's restart limit | replace the Worker, close |
| a `provider_refusal` (3 identical normalized 400s) | stop retrying | inspect and start again, replace the Worker, or close |
| an install on a Host that fails (the Host is its subject; it names the tool and the file to blame) | none | fix the file or the tool, outside jidoka |
| a Forge that cannot do something the Factory wants to export (a Forge for one Project) | none | suppress |
| an Agent whose CLI lacks a flag jidoka passes (the Host is its subject) | the Factory places no Worker on that Host with that Agent, and replaces none, which is a Wait that names the Failure | change the toolchain version in the configuration, so that a version with the flag is provisioned |
| wrq is unreachable or returns an unreadable result | the Agent's done waits for [Evidence verification](../work/pipeline.md#evidence-from-wrq); this is not silence | restore the connection or correct the response from wrq |

## Causes

Every ended Job and every Failure has exactly one Cause, from a closed list, and the Factory refuses to record one without it. A Cause is derived from typed Events, never from the text of a message or a log. The Cause of a Failure is its kind, in the table above.

The Cause of an ended Job says what follows:

| Cause | What follows |
|---|---|
| Done with an outcome | Start the Step the outcome routes to. |
| Reply to an Input | A Role resumed off its Step answers and ends without a done. No Decision request is sent. |
| Decision request or exit without done | Ask the Coordinator. |
| Handoff | Wait for a person. |
| Crash, silence or start that failed | Open a Failure and start its mechanical response. |
| Superseded | The replacement's Job carries on the work. |
| Closed by a person or their Manager | Nothing follows. |

A refusal of a done, such as Evidence that is not whole, ends no Job: its count ends in a Decision request.

## Action history

Everything that happens to a Failure is traceable, so that retrospectives and later improvements can learn from it. Each action on a Failure, a Message or a waiting Step by a person, their Manager, the Coordinator or the Factory itself (replace, close, suppress, release, approve, select, answer) is an Event that names the action, who took it (a User, with their Manager beside them if any, the Coordinator, or the Factory), the Failure or Message, the Cause of the Failure it concerns where there is one, and the time.

A Failure's resolution records how it ended: it cleared by itself, a mechanical response ended it, or an action did, with that action's Event. The Events of one Failure, from the first report to its resolution, are read together in the UI and by a Manager.

The actions offered for a Failure, a Message or a waiting Step are exactly those the Factory would accept now (a Failure's column above, narrowed by its state and the Access of the person), so the UI and a Manager's tools show no action that fails when used. The Causes are kept as data, and retrospectives count Jobs and Failures by Cause.
