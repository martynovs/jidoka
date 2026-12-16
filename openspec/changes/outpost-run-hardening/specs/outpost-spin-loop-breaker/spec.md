# Spec: Outpost Spin-Loop Breaker

## Purpose

Detect active tool-call retry spin-loops on the Outpost from incremental Session file tailing and break them directly via the terminal driver without waking the Coordinator prematurely.

## ADDED Requirements

### Requirement: Content-hashed interleaved tool-call repetition detection
While incrementally tailing each Agent's Session files, the Outpost SHALL canonicalize each completed tool call into a SHA-256 digest of `(tool_name, canonical_args, result_hash, is_error)` without retaining raw tool output buffers, and track per-operation repeat counts across interleaving (`A → B → A → B → A`). The detector SHALL trigger at asymmetric thresholds of **3** identical failed completions or **10** identical succeeding completions.

#### Scenario: Interleaved failing tool loop triggers at 3
- **WHEN** a Worker executes tool call `A` (failing) interleaved with other calls `B` and `C` until `A` has produced the same failing digest 3 times
- **THEN** the Outpost triggers the spin-loop breaker

#### Scenario: Three identical succeeding reads do not trigger
- **WHEN** a Worker executes the same succeeding read tool call 3 times
- **THEN** the detector does not trigger (threshold for succeeding completions is 10)

### Requirement: Direct terminal-driver nudge to break spin-loops
When the spin-loop detector triggers, the Outpost SHALL NOT close the Run and SHALL NOT wake the Coordinator first. Instead, the Outpost SHALL send a direct steering nudge to the Worker via its terminal driver instructing it to stop, inspect what is wrong, and report or send a Decision request.

#### Scenario: Spinning Worker receives direct terminal nudge
- **WHEN** the spin-loop detector triggers for an active Worker
- **THEN** the Outpost injects a steering nudge through the terminal driver naming the repeated operation and streak count, leaving the Run open for the Worker to recover or send a Decision request
