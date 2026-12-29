# Spec Delta

## Purpose

Let a Factory admin upgrade the Factory and its Outposts to the same published build and recover from an interrupted upgrade without discarding live work.

## ADDED Requirements

### Requirement: A release identifies a complete set of builds
Each published release SHALL identify one full source commit embedded in the Factory image and both Outpost builds, the immutable image digest, archive checksums, supported targets and live upgrade compatibility. Only complete, verified releases SHALL be selectable for self-update.

#### Scenario: A main build succeeds
- **WHEN** the image for Linux x86-64 and Outpost archives for Linux x86-64 and macOS arm64 pass publication checks
- **THEN** a single release identifies all three artifacts and their common commit, and the default selection can advance to it

#### Scenario: Publication stops after the image is uploaded
- **WHEN** an archive is missing or reports a different build
- **THEN** the previous complete release remains the default and no update selects the incomplete set

### Requirement: Live updates target compatible builds
Only a Factory admin SHALL initiate an update through the Web UI or its API. The Factory SHALL pin a compatible published build per request before installation. Outpost updates SHALL target the running Factory build. Live updates SHALL refuse unknown compatibility, incompatible Link or stored data changes, and overlapping changes that could invalidate the selected pair.

#### Scenario: Main advances between clicks
- **WHEN** a Factory admin upgrades the Factory and a newer release appears before they click Update on an Outpost
- **THEN** that Outpost still receives the running Factory's exact build

#### Scenario: A coordinated stop is needed
- **WHEN** a release cannot communicate with a registered Outpost, preserve active Workers or safely return to the previous stored data format
- **THEN** the live update is refused before replacement and the UI directs the Factory admin to the maintenance procedure

#### Scenario: A registered Outpost needs an intermediate build
- **WHEN** an Outpost can speak the proposed Factory's Link version but cannot safely upgrade directly to that build
- **THEN** the Factory refuses the coordinated live update before switching its own image

### Requirement: Installation is bounded and recoverable
Both update commands SHALL use direct execution with validated inputs and bounded duration. Installation SHALL verify the selected artifact before activation, preserve the previous deployment and avoid partial binaries or unit files. An unsuccessful command SHALL return nonzero with concise, secret-free diagnostics.

#### Scenario: The selected artifact is invalid
- **WHEN** the target is invalid, an archive fails verification, or the pulled image digest differs from the release
- **THEN** the existing deployment remains selected and the update is reported as failed with a reason

#### Scenario: The new deployment cannot start
- **WHEN** the requested build fails to become healthy within the activation deadline
- **THEN** the deployment supervisor restores the previous compatible build and reports failure, or calls for manual recovery if restoration cannot be verified

### Requirement: Completion requires the running build
The Factory SHALL record completion only after a healthy restart confirms the selected full commit for the correct request and component. Reconciliation SHALL survive interruption, reject stale results, and permit retry after a confirmed failure. An indeterminate result SHALL NOT authorize a second installation.

#### Scenario: HTTP works but an active Outpost cannot reconnect
- **WHEN** the new Factory serves HTTP but fails to reconcile over the Link with a previously connected Outpost carrying active work by the deadline
- **THEN** the supervisor restores the previous Factory build rather than accepting HTTP health as success

#### Scenario: The previous build restarts
- **WHEN** an update command exits successfully but the original build restarts with a different commit than requested
- **THEN** the update cannot complete successfully even if the package versions match

#### Scenario: The acknowledgement is lost
- **WHEN** activation succeeds and the completion acknowledgement is lost
- **THEN** reconciliation converges on one completion for the matching request without reinstalling or changing a later request

### Requirement: Compatible upgrades preserve active work
A compatible Factory and Outpost upgrade or rollback SHALL preserve active terminals, Worker bindings, Sessions, Worktrees and Leftovers. A restart SHALL adopt surviving Workers without starting duplicate Runs.

#### Scenario: A Worker is active during both upgrades
- **WHEN** the Factory restarts and its Outpost then upgrades while an Agent is working
- **THEN** the same Worker continues in the same terminal with its Session and local changes intact and can make authenticated MCP calls after reconnection

#### Scenario: A terminal disappears unexpectedly
- **WHEN** a terminal recorded before activation is missing on restart without a confirmed end to its Run
- **THEN** the update cannot complete, a replacement terminal cannot satisfy readiness, and the missing Run is reported for recovery
