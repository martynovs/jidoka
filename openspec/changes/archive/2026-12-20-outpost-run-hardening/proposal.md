# Proposal: Outpost Run Hardening

## Why

Silent, spinning, overflowing, or cleanly-exited Runs currently fall into coarse silence/crash restart loops that can loop forever (restarting a `context_overflow` Run in the same Session), burn restart limits during transient LLM provider outages, miss active tool-retry spin-loops, or leave behind lingering OS processes and hidden untracked Leftovers when a Worktree is retired.

## What Changes

- Add typed Events and Failure Causes for `context_overflow` (one-shot fresh Session renewal before opening a Failure) and LLM provider faults (`provider_auth_failed`, `provider_outage`, `provider_refusal`), classified strictly from HTTP status and machine error codes.
- Track `wrq` invocations through an Outpost loopback HTTP proxy (with a thin `wrq` binary wrapper fallback while `wrq` uses a Docker context) and add a per-inference watchdog with a synthetic `stopped: time-limit` resume note.
- Add Outpost driver hygiene: strip failed Pi `thinking` blocks on resume, attach the Run id to Outpost hooks/watchers, detect pre-first-turn startup dialogs, and run a bounded Worktree mtime check before restarting a silent Run.
- Add an Outpost-side content-hashed interleaved tool-call repetition detector over collected Session files that breaks active spin-loops by sending a direct steering nudge via the terminal driver.
- Harden Worker teardown and Worktree hygiene: Project-configured cleanup commands in `.jidoka/` (read from the default branch, run as the Agents' user), OS birth-time-verified process-holder sweeping, fail-closed Leftovers inspection (`--untracked-files=all`), `git merge-tree --write-tree` squash-merge verification, `git clean -ffdq` discard, and optional `GIT_CONFIG_COUNT` AI-trailer stripping.

## Capabilities

### New Capabilities
- `outpost-run-watchdogs`: Per-inference watchdogs, Outpost `wrq` proxy/wrapper tracking, `context_overflow` one-shot Session renewal, strict typed LLM-provider Failure Causes, Pi failed-thinking stripping, per-Run hook ids, startup-dialog detection, and pre-restart Worktree mtime checks.
- `outpost-spin-loop-breaker`: Content-hashed interleaved tool-call repetition detection over Session files with direct terminal-driver steering nudges.
- `worktree-teardown-hygiene`: Project-configured cleanup commands, birth-time-verified process sweeping, fail-closed Leftovers and squash-merge verification, double-force discard, and optional AI-trailer hook chaining.

### Modified Capabilities

## Impact

- `docs/events.md` and `docs/work.md` (already updated).
- Outpost Agent drivers, Session file tailer, `wrq` proxy/wrapper, and Worktree lifecycle code (`crates/outpost-driver`, `crates/outpost-cli`, `crates/domain`, `crates/protocol`).
- Factory Failure Cause enum and Session-renewal Event handling (`crates/domain`, `crates/factory-store`, `specs/failure`).
