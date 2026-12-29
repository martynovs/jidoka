# Design

## Context

Issue #23 implements [ADR 0011](../../../docs/adr/0011-mise-provisions-agents-and-project-tools.md) and [the startup contract](../../../docs/work.md). `outpost-cli` discovers kinds at startup in `app.rs`; `sync.rs` also advertises explicit capabilities, probes Subscriptions, opens terminals and adopts them after restart. Changing only `agent.rs` would leave other paths using unverified programs.

## Goals / Non-Goals

**Goals:** Provision before placement without a circular dependency on a Brief. Keep the existing Command claim, Mirror and terminal ownership boundaries.

**Non-Goals:** Installing mise, terminal drivers or Subscription credentials; provisioning a Manager; treating Project code as isolated from other code under the same Agents' user.

## Decisions

1. **Separate pins from Role selection.** Use Factory-managed global configuration keyed by Agent kind, not the Project layers in `layers.rs`. Supply exact versions and approved mise tool identifiers for the six supported kinds through an authenticated Link read before advertisement. Bind responses, advertisements and start authorization to a configuration revision. Reject stale or missing revisions on both sides, including explicitly configured Host capabilities. Withhold an unpinned kind; never infer it from a binary or a Role. Keep explicit program launches after `--` distinct from Factory-selected kinds; they cannot claim those capabilities or bypass Project preparation.
2. **Publish only verified installations.** Keep authoritative configuration and locks in private Outpost state. Serialize preparation by pin and machine target. Use mise in a clean, separate directory as the Agents' user, with isolated configuration and data roots, not from a Worktree. Generate a lock with mise for a new pin, retain it and install locked; reject drift instead of regenerating a failed lock. Keep versioned installs while in use. Resolve the actual executable, not a shim. Verify version and exact option names in the applicable help, including subcommands, resume and supported `read_only` options, against the same argument definitions used by `agent.rs`. Require successful probes. Cache by pin, executable identity and required flags; recheck after restart or change. Disable built-in updates where supported. Use the verified path also for `agy` quota probes. Freehand remains ineligible for `read_only`.
3. **Prepare inside the terminal.** After a claim and Mirror preparation, extend the private pending-open file with the attempt identity. Register bounded preparation with the Factory before starting mise. Refusal or expiry keeps the unstarted Worker in a Wait, not in Agent silence checks. Start its silence clock only on confirmed launch. A deadline fences further launch authorization and records a preparation timeout, not an install Failure. Reconcile the original attempt and terminal: adopt an already authorized Run if confirmed, report an observed installation failure, or allow retry only on proof that no Run or helper remains. A late install result cannot authorize launch. Independent Host and Link faults still follow their own rules.

   Launch a fixed helper through the driver as the Agents' user. Let mise install and apply the Worktree configuration, keeping the Agent path and required MCP settings independent of Project tool selection. Pass arguments as data. Use a bounded result channel tied to the attempt; never interpret terminal text as success. After all hooks, recheck the claim, current pin and binary. For read-only review require both the exact Brief commit and a clean Worktree; refuse without resetting local work. Only then issue the Run bearer and configure MCP and wrq access. Do not activate Run watchdogs or report a start on terminal creation alone. Reconcile the same terminal on restart; wait on ambiguous state rather than open a second terminal. Retry only after the prior helper has stopped. Project hooks are not exactly-once.
4. **Distinguish installation and CLI Failures from a general Host fault.** Follow [the Cause table](../../../docs/events.md): an install failure needs correction, not a mechanical Worker restart. A missing flag excludes that kind on the Host and leaves a Wait naming the Failure; neither Cause triggers replacement. Report typed Events with duration, outcome, versions and bounded tool/file or flag diagnostics, never raw output or environment. Track affected kinds or Worktrees within each Host and Cause so one success cannot clear another fault. Clear only on evidence of repair or withdrawal of the affected configuration, never a routine Host health check. Re-evaluate corrected pins before placement and changed Project inputs on a valid retry, without blocking Link reconciliation on downloads.

   Derive the affected Project from the verified Worker binding, not a path supplied by a hook. Keep one open Failure per Host and Cause. Add Alerts for each newly affected Project even when joining an existing Failure. Restrict file details to the Outpost and that Project's human and Coordinator Inboxes.
5. **Replay the decisions.** The sans-IO decision in `domain` and its model in `specs/provisioning` separate pin observation, install, verification, advertisement, claim, terminal preparation, launch and acknowledgement. Model a changed pin, supersession, expiry, two fault sources, restart and delayed results. Check no stale authorization, false clear or duplicate launch. Real driver and mise tests must establish the OS and executable assumptions the model cannot prove.

## Risks / Trade-offs

- Tool identifiers and help vary by release → verify each supported mapping on a clean Host, including `antigravity-cli` → `agy`; never assume a short name supplies the binary.
- Repository configuration can execute arbitrary code as the Agents' user → keep Outpost state inaccessible and never execute a user-writable binary as the Outpost. Absolute paths prevent name shadowing, not malicious changes by the same OS user.

## Migration Plan

Install mise for the Agents' user, configure exact pins, upgrade matching Link peers and verify advertisement before admitting new starts. Adopt existing terminals without reprovisioning their live Runs. To roll back, stop new starts, preserve Worktrees, Sessions and locks, restore the previous matching pair and its previously provisioned Agent programs.
