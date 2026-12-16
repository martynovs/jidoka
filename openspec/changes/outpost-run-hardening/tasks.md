# Tasks: Outpost Run Hardening

## 1. Typed Events and Failure Causes
- [ ] 1.1 Add `context_overflow`, `provider_auth_failed`, `provider_outage`, `provider_refusal`, and `wrq` start/finish Event variants in `api/protocol/` and `crates/protocol`.
- [ ] 1.2 Extend `specs/failure/failure.qnt` and `crates/domain::failure` with the new Failure Causes and one-shot `context_overflow` Session renewal transition, keeping replay tests green.

## 2. Outpost Watchdogs and `wrq` Tracking
- [ ] 2.1 Implement strict HTTP/machine-code provider error classifier (with unit tests proving free-text `"auth"`/`"token"` never triggers `provider_auth_failed`).
- [ ] 2.2 Add Outpost loopback `wrq` HTTP proxy (or `PATH` wrapper fallback) emitting start/finish Events and auto-tagging `(Project, issue, Worker, Worktree)`.
- [ ] 2.3 Add per-inference watchdog paused during tool/`wrq` waits and synthetic `stopped: time-limit` resume note.
- [ ] 2.4 Add Pi failed-thinking block stripping on resume, per-Run hook id filtering, pre-first-turn startup-dialog detection, and bounded pre-restart Worktree mtime check.

## 3. Spin-Loop Breaker
- [ ] 3.1 Add incremental SHA-256 `(tool_name, canonical_args, result_hash, is_error)` interleaved streak tracker (3 fail / 10 pass) to the Outpost Session tailer.
- [ ] 3.2 Wire trigger to send a direct steering nudge through the Outpost terminal driver.

## 4. Worktree Teardown Hygiene
- [ ] 4.1 Read `.jidoka/` cleanup commands from the Mirror's default branch and run them as the Agents' user before Worktree retirement.
- [ ] 4.2 Add birth-time-verified `lsof`/`/proc` process-holder sweep (with unresolved-process reporting on unreadable process table).
- [ ] 4.3 Switch Leftovers inspection to `git status --porcelain --untracked-files=all`, add `git merge-tree --write-tree` squash-merge verification, use `git clean -ffdq` on discard, and add optional `GIT_CONFIG_COUNT` AI-trailer hook chaining.
