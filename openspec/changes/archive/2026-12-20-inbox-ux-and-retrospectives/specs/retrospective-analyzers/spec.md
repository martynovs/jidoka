# Spec: Retrospective Analyzers

## Purpose

Measure whether the Factory stops the line when it must and surface high-friction refusal loops from already-recorded Events and collected Sessions.

## ADDED Requirements

### Requirement: Every refusal names what passes
Every Outpost or Factory refusal of an Agent's MCP call or `done` report SHALL state the exact missing field, valid values, or missing Evidence required to pass so the Agent can succeed on its next call without exploratory turns.

#### Scenario: Refused done specifies exact missing Evidence
- **WHEN** an Agent submits `done` missing a required `wrq job` Evidence id
- **THEN** the refusal Reply names the exact required `wrq job` name and expected content hash condition

### Requirement: Offline Miss Deriver over recorded Events
The Factory SHALL provide a read-only offline retrospective query over recorded Events that identifies every Coordinator decision that did not escalate, followed within 24 hours on the same issue by a Failure, revert, or human Input, emitting candidate missed-escalation records for review.

#### Scenario: Non-escalated decision followed by Failure within 24 hours is flagged
- **WHEN** the offline Miss Deriver scans recorded Events and finds a Coordinator decision without Escalation followed 3 hours later by a Failure on the same issue
- **THEN** it emits that decision as a candidate missed-escalation record

### Requirement: Offline Session refusal-friction miner
The Outpost or retrospective tooling SHALL provide a read-only offline analyzer over collected Sessions (ADR 0020) that scans refused MCP calls and refused `done` reports, measures follow-up recovery turns and tool calls, and ranks the highest-friction refusal patterns.

#### Scenario: Repeated refusals ranked by recovery turns
- **WHEN** the refusal-friction miner analyzes collected Sessions
- **THEN** it outputs a ranked report of refusal types ordered by total recovery turns and tool calls spent
