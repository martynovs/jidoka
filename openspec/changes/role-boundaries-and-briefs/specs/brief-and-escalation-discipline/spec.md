# Spec: Brief and Escalation Discipline

## Purpose

Prevent scope creep and fix-loop thrashing across review visits, catch broken developer environments before edits begin, and keep human-facing Messages clear and actionable.

## ADDED Requirements

### Requirement: Intent separation and pre-edit dry-run in fixed Brief sections
The Factory's unremovable fixed Brief sections SHALL keep original Forge issue intent distinct from planner and Coordinator notes (reviewers judge acceptance against the original issue; developers and planners state explicit out-of-scope boundaries) and SHALL instruct developer Workers to verify required `mise` tools and `wrq` reachability with a cheap read-only check before their first edit.

#### Scenario: Developer checks environment before first edit
- **WHEN** a developer Worker starts a Job in a broken `mise` or unreachable `wrq` environment
- **THEN** its fixed Brief instructs it to detect and report the broken environment before writing code

### Requirement: Self-contained outcome language in human-facing Messages
Fixed Brief sections for the Coordinator and Managers SHALL instruct them to write Escalations, Handoffs, and Notices in project outcomes and decisions (avoiding internal plumbing jargon), with every Message self-contained including full Forge URLs and the exact decision needed.

#### Scenario: Coordinator Escalation is self-contained
- **WHEN** the Coordinator sends an Escalation to the human Inbox
- **THEN** the Message states the project outcome, full Forge URL, and exact decision required without relying on prior turns

### Requirement: Repeated same-theme Finding escalation and 5-part Escalation structure
In addition to escalating a single blocking Finding disputed past its limit, the Coordinator SHALL escalate when different Findings repeatedly hit the same category or subsystem across Step visits. Every Escalation SHALL carry five structured parts: (1) original requirement, (2) proposed expansion or tradeoff, (3) smallest compliant alternative, (4) concrete consequences of accept vs. decline, and (5) recommendation with rationale.

#### Scenario: Repeated same-category Findings trigger structured Escalation
- **WHEN** successive review visits raise distinct blocking Findings in the same category or subsystem showing an underlying design mismatch
- **THEN** the Coordinator sends a 5-part Escalation to the human Inbox instead of looping development indefinitely
