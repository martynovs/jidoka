# Spec Delta

## Purpose

Give each Worker the Agent version selected by the Factory and the tools selected by its Worktree, without requiring manual Agent installation or exposing Outpost secrets.

## ADDED Requirements

### Requirement: The Factory determines Agent versions
The Outpost SHALL provision configured Agent kinds through mise using exact Factory pins and an Outpost-owned toolchain and lock outside every Worktree. It SHALL NOT take Agent pins from a Project or fall back to `PATH`. Only verified kinds for the current pins SHALL be eligible for new placements on that Host.

#### Scenario: An empty Host joins
- **WHEN** a Host with mise but no Agent programs joins with pins for Claude Code, Codex, Pi, Antigravity (`agy`), OpenCode and Freehand
- **THEN** the Outpost installs each configured kind and advertises it only after verification, without waiting for a Worker to be placed

#### Scenario: A pin changes while an install is outstanding
- **WHEN** the Factory changes or removes a pin before the old result reaches it
- **THEN** neither the obsolete result nor a previously advertised capability authorizes a new placement, and an existing Run continues undisturbed

#### Scenario: A Manager-only Outpost connects
- **WHEN** an Outpost with no Hosts connects without mise
- **THEN** Manager calls remain available and the Outpost installs and advertises no Agent kinds

### Requirement: Verification and launch use the same Agent
The Outpost SHALL verify the pinned binary's identity and required CLI flags using its version and help output as the Agents' user. It SHALL use that verified absolute path for Agent probes, starts and resumes. It SHALL refuse an unsupported `read_only` Role rather than omit restrictions.

#### Scenario: A Worktree supplies a conflicting Agent
- **WHEN** the Project puts a different program of the same name first on `PATH`
- **THEN** the Agent started or resumed is still the verified pinned binary

#### Scenario: A new binary lacks a required flag
- **WHEN** verification at provisioning or after a binary change finds a required launch or supported `read_only` flag missing
- **THEN** the Outpost withholds that kind and reports a Host Failure naming the kind and flag; the Factory ties the resulting Wait to that Failure without replacing active Workers or excluding other verified kinds

### Requirement: Project provisioning precedes each new Run
Before starting an Agent in a Worktree the Outpost SHALL install the Project's requested tools on demand in the Worker's own terminal as the Agents' user. It SHALL honor the Worktree's mise configuration in full, including environment, hooks, templates, scripts and source builds, without providing Outpost secrets or Forge keys. A Worktree without configuration SHALL need no Project install.

#### Scenario: A resumed Session uses a changed tool version
- **WHEN** a new Run resumes a Session after the Worktree's mise configuration changed
- **THEN** the new Run sees the requested tools and environment, and install hooks run without access to Outpost state

#### Scenario: A hook changes review content without moving the head
- **WHEN** preparation leaves a read-only review Worktree dirty or at a different commit than the Brief requires
- **THEN** the Outpost refuses launch and preserves the Worktree and Leftovers

#### Scenario: Installation takes longer than the Role's silence limit
- **WHEN** the current preparation exceeds the silence limit but remains within its installation deadline
- **THEN** the Factory does not report Agent silence or supersede the Worker for it; the Agent's silence clock begins at confirmed launch

#### Scenario: Preparation expires without confirmation
- **WHEN** an attempt expires and remains unresolved past the silence and replacement thresholds on an otherwise healthy Host and Link
- **THEN** the Factory records a timeout and keeps the Worker in a Wait without inferring an install failure, silence or replacement; the Outpost reconciles the original terminal before any retry

#### Scenario: An Outpost restarts during preparation
- **WHEN** the Outpost reconnects to a terminal preparing a Worker or already running its Agent
- **THEN** it distinguishes preparation from a started Run, never launches twice, and neither repeats setup inside a live Run nor loses its Session or Leftovers

### Requirement: Provisioning failures and recovery are visible
The Outpost SHALL report install outcomes, elapsed time and installed versions as Events. Failed provisioning SHALL prevent the affected start and open a Host Failure identifying the tool and any responsible file. It SHALL NOT report success for a partial install or close an unrelated Failure.

#### Scenario: A Project install fails despite a local substitute
- **WHEN** mise cannot install a requested version but a program with that name exists on `PATH`
- **THEN** the Agent does not start, the installer receives no Run bearer, and the Failure and timing Event identify the failed attempt without disclosing secrets or triggering Worker replacement

#### Scenario: Two Projects have failing configuration on one Host
- **WHEN** each Project's own mise file causes an install failure while the first Failure remains open
- **THEN** the Outpost's Inbox receives an Alert and each affected Project's human and Coordinator Inboxes receive Alerts about their own file without exposing the other Project's diagnostics

#### Scenario: A retry succeeds
- **WHEN** the affected installation and verification succeed on retry for the current configuration
- **THEN** the fault clears, the Factory sees the installed versions and duration, and only a still-current Worker with a valid claim can start
