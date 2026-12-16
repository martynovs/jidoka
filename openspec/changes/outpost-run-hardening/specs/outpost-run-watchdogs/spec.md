# Spec: Outpost Run Watchdogs

## Purpose

Define Outpost-side Run watchdogs, `wrq` call tracking, one-shot `context_overflow` Session renewal, strict typed LLM-provider Failure classification, and startup/resume hygiene for Claude Code, Codex, and Pi Runs.

## ADDED Requirements

### Requirement: One-shot context-overflow Session renewal
The Outpost SHALL emit a typed `context_overflow` Event when an Agent Run hits a context-window overflow. On the first occurrence for a Job, the Factory and Outpost SHALL open a fresh Session (recorded with the Factory) pointing to the prior Session and branch state, and redeliver unread Inbox Messages. On a second consecutive `context_overflow`, the Factory SHALL open a Failure.

#### Scenario: First context overflow renews Session
- **WHEN** an Agent Run emits `context_overflow` for the first time in a Job
- **THEN** the Outpost opens a fresh Session pointing to the prior Session and branch state, records the new Session with the Factory, and redelivers unread Inbox Messages

#### Scenario: Second consecutive context overflow opens Failure
- **WHEN** the renewed Session hits `context_overflow` consecutively
- **THEN** the Factory opens a Failure with Cause `context_overflow` and does not renew again

### Requirement: Strict typed LLM-provider Failure Causes
The Outpost SHALL classify LLM-provider faults strictly from HTTP status codes and machine error codes, never by substring-matching free text. `provider_auth_failed` (401/403 and machine auth codes) SHALL open a Failure with no restarts; `provider_outage` (429/5xx/transient) SHALL back off without burning the Role's restart limit; `provider_refusal` (3 identical normalized 400s) SHALL stop retrying and open a Failure.

#### Scenario: Auth failure does not burn restarts
- **WHEN** an Agent Run fails with HTTP 401 or a machine auth error code
- **THEN** the Outpost emits `provider_auth_failed` and the Factory opens a Failure with zero mechanical restarts

#### Scenario: Free-text mention of auth or token is not misclassified
- **WHEN** a tool output or error prose contains `"token"` or `"auth"` without an HTTP 401/403 or machine auth code
- **THEN** the Outpost SHALL NOT emit `provider_auth_failed`

#### Scenario: Repeated identical 400 stops retrying
- **WHEN** an Agent Run receives 3 identical normalized HTTP 400 refusals in a row
- **THEN** the Outpost emits `provider_refusal` and stops mechanical retries

### Requirement: Outpost wrq call tracking
The Outpost SHALL observe `wrq` calls through a loopback HTTP proxy (`WRQ_URL` authenticated with the Agent's bearer for that Run, or a thin `wrq` wrapper on `PATH` while `wrq` uses a Docker context), keeping `wrq`'s credential in the Outpost, attaching `(Project, issue, Worker, Worktree)` to every `wrq job`, and emitting typed start/finish Events while preserving Factory-side Evidence verification.

#### Scenario: Long wrq job emits tracked Events
- **WHEN** a Worker runs `just ci gate` via the Outpost's `wrq` proxy
- **THEN** the Outpost attaches `(Project, issue, Worker, Worktree)` to the `wrq job` and emits typed `wrq` start and finish Events

### Requirement: Per-inference watchdog and synthetic time-limit resume note
With `wrq` and tool waits tracked, the Outpost SHALL enforce a shorter per-inference watchdog paused during tool and `wrq` execution. When the Outpost cuts a hung inference turn and resumes, it SHALL inject a synthetic `stopped: time-limit` note stating the harness hit a time limit rather than a person cancelling.

#### Scenario: Hung inference turn resumes with synthetic time-limit note
- **WHEN** an Agent's LLM inference exceeds the per-inference limit with no active tool or `wrq` call
- **THEN** the Outpost cuts the turn and injects a synthetic `stopped: time-limit` note on resume so the Agent verifies side effects before continuing

### Requirement: Pi failed-thinking strip and Run-scoped hook filtering
The Outpost SHALL strip `type: "thinking"` blocks from errored or aborted Pi assistant turns before resuming a Pi Session, and SHALL attach the Run id to all Outpost-local hooks and watchers, discarding late signals from prior Runs.

#### Scenario: Late hook from prior Run is ignored
- **WHEN** an Outpost-local hook arrives carrying a Run id from an already-ended Run
- **THEN** the Outpost discards it without emitting an Event

### Requirement: Pre-first-turn startup dialog detection and Worktree mtime check
Before any `working` Event has fired, the Outpost SHALL detect interactive startup dialogs (workspace trust, sign-in pickers) and emit `waiting for human input` or `start that failed` immediately. Right before restarting a Run declared silent, the Outpost SHALL run a depth- and time-bounded mtime check on the Worktree and defer restart if files changed within the quiet window.

#### Scenario: Pre-first-turn startup dialog fails fast
- **WHEN** a newly started Run has emitted no `working` Event and its terminal tail matches a known interactive startup dialog
- **THEN** the Outpost emits `waiting for human input` or `start that failed` immediately instead of waiting for the silence limit
