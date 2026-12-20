# Spec: Host Vitals and Reconciler

## Purpose

Prevent OOM and disk-full cascades by gating new Job placement on live Host vitals, and catch stranded active Courses deterministically with a periodic read-only reconciler.

## ADDED Requirements

### Requirement: Host vitals for placement admission
Each Outpost SHALL report lightweight live Host pressure vitals (available RAM, free disk on the Worktree volume, CPU load) alongside static Host slot counts. When a Host exceeds configured pressure thresholds, the Factory SHALL hold back new Job placement on that Host and record a typed Wait naming the Host, without closing already-running Workers.

#### Scenario: Pressured Host holds back new placements without killing Workers
- **WHEN** a Host has free slots but reports free disk below its admission threshold
- **THEN** the Factory places no new Jobs on that Host, records a typed Wait for queued issues, and leaves running Workers untouched

### Requirement: Stranded-Course reconciler
The Factory SHALL run a periodic read-only reconciler over all active Courses asserting that every active Course has either a live Job or a valid typed Wait, and is not Waiting on a Host while an eligible Host has room. If any active Course violates this invariant, the Factory SHALL emit an Alert.

#### Scenario: Stranded Course emits Alert
- **WHEN** an active Course has no live Job and no active typed Wait
- **THEN** the reconciler emits an Alert naming the stranded Course
