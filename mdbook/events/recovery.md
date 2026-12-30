# Agent and Host recovery

## Provisioning on a Host

A `provisioned` Event records the Host, tool, version when known, elapsed milliseconds and outcome. An Agent installation names its kind and pin revision, including when a prerequisite fails. A Project installation names the Worker, preparation attempt and an opaque Worktree identifier.

Only a complete installation reports `installed`, once per tool per attempt. `withdrawn` means the configuration no longer requires the installation. A file is a path relative to the Worktree, such as `.mise/conf.d/tools.toml`. Diagnostics are bounded identifiers, not terminal output or environment variables.

### Installation and CLI faults

`install_failed` and `cli_failed` are separate Causes. An incompatible CLI names the missing flag when known. A failed Agent kind is withheld on that Host; a Step waiting for it names the Failure. A failed Project install leaves its Worker waiting before launch. Neither Cause starts the Host's replacement clock or takes down other kinds. A preparation timeout alone establishes neither Cause.

Repeated reports join one open Failure per Host and Cause. The Outpost's Alert lists the affected installations. The Factory identifies a Project by the current Worker's Outpost and Host binding, never by the reported file. Each Project whose file is at fault gets an Alert in its human and Coordinator Inboxes, even if another Project already reported the same Cause. Other Projects' Coordinators on the Host can see the Failure, not that Project's tools or file.

### Clearing a provisioning Failure

A verified installation for the current pin or removal of the pin clears that kind's fault. A successful retry or removal of the Worktree configuration clears only that Worktree's fault. Success in a different Worktree for the same issue and Role does not clear it. The Failure and its Alerts last until the last affected installation clears. Replaying a report, receiving a stale Agent result or clearing an ordinary Host fault does not clear a provisioning Failure.

## An Agent that stops working

When an Agent stops working with no Event that explains it, the issue is in a Wait of unknown reason.

The Factory is the only detector. Silence is no working Event for longer than the Role's silence limit (the Coordinator's differs, below), and it is a Failure the Factory opens, not an Event type. The limit, how many times to ask and how long to wait for a reply before restarting are configured per Role in the layers described in [work](../work/briefs.md), the Coordinator's Role having its own.

The Wait now names the Failure, which is visible to the Coordinator, to the Users and to their Managers. A Failure of a Worker other than the Coordinator's gets an Alert in the Coordinator's Inbox and in the human Inbox; a Failure of the Coordinator's Worker, which cannot act on its own, gets one in the human Inbox only.

### Reports and restarts

The Factory has the Outpost ask the Agent for a report, a short status sent back through MCP that is defined in the fixed Brief sections, so every Role answers the same way.

With no reply, the Outpost runs a cheap bounded mtime check on the Worktree (so a Worker quietly writing files is not interrupted), and if still silent stops the Agent and starts it again in the same terminal window: the same Worker, slot, Session and Worktree, with no supersession.

For Pi, the Outpost strips `type: "thinking"` blocks from errored or aborted turns before resuming so broken reasoning does not poison the next Run.

With `wrq` and tool waits tracked, the Outpost also runs a shorter per-inference watchdog on LLM inference alone; when it cuts a hung turn and resumes, it injects a synthetic `stopped: time-limit` note stating the harness hit a time limit (not a person cancelling) so the Agent verifies side effects instead of abandoning work.

A crash follows the same responses from the restart on. When the configured asks and restarts are used up, the Failure stays open and visible, with its Alerts, for people to act on: a person or their Manager replaces the Worker or closes the Failure through the UI or MCP. An Agent within its wait timeout after a Decision request is not silent.

### Repeated tool calls

To catch an active spin-loop that keeps emitting `working` Events, the Outpost incrementally hashes completed tool calls (`(tool_name, canonical_args, result_hash, is_error)`) while tailing each Agent's Session files ([ADR 0020](../adr/agents.md#adr-0020)) and tracks streaks across interleaving (`A → B → A → B → A`) with asymmetric thresholds (3 identical failed completions or 10 identical succeeding completions).

When triggered, the Outpost does not close the Run or wake the Coordinator first: it sends a direct steering nudge to the Worker via the terminal driver instructing it to stop, inspect what is wrong, and report or send a Decision request.

### Coordinator silence

A Coordinator is silent when its Inbox goes unanswered past its limit, and it follows the same responses with the Coordinator's Worker as the Failure's subject; a Coordinator that exits without done, or waits for input it did not plan for, is the same Failure, since no Coordinator is above it to receive a Decision request.

## A Host or an Outpost that fails

Either the Outpost reports a fault of one Host, or the link to the Outpost goes quiet, which affects all of its Hosts. Two thresholds apply to the work of each Role, both configured per Role in the layers described in [work](../work/briefs.md):

- **Fast threshold:** past it the Factory places no new work of that Role on the affected Hosts.
- **Slow threshold:** the Factory replaces each affected Worker on another eligible Host of the same Outpost, if reachable, or of another Outpost. The same [Session rules](../work/sessions.md#returning-to-a-host) apply to a Coordinator.

A Worker holding unpushed work, which its Outpost reports in an Event, gets a longer slow threshold. A mise install that fails on a Host is a Failure of that Host that stops new work needing that tool being placed there; it replaces no running Worker.

The silence of the old Workers opens no Failure of their own and starts no response to silence: it belongs to the Host or Outpost Failure.

### Command claims

The Factory decides a Command in one transaction with its state change and records it, and it carries the Command to the Outpost by cursor. The Factory records which Worker is the current one for each issue and Role, and for the Project in the Coordinator's case.

A Command is an offer: an Outpost applies none, including "start a Worker", until it asks the Factory for a claim and the Factory grants it from its own store. A claim for a Command that was voided, or for a Worker that is not the current one, is refused and recorded as an Event, so an Outpost that comes back hours later starts nothing stale ([ADR 0009](../adr/outposts.md#adr-0009)).

### Supersession

A replacement supersedes the old Worker: in one transaction the Factory makes the replacement the current Worker and voids the old Worker's unclaimed Commands, and it refuses any report or Message from a superseded Worker.

The Factory records the supersession as an Event in its store; the old Outpost learns it when it reconciles, stops the superseded Workers, and records the supersession in its own store; it applies a grant and reconciles one at a time, so a grant that arrives after the record is not applied. What they hold unpushed is treated as leftovers. The replacement starts from the branch as pushed on the Forge.

A person or their Manager may also replace a Worker on a Host that can be reached: the replacement resumes the Session and reuses the Worktree once the old Agent has been stopped, and only an unreachable Host gives the start from the Forge branch.
