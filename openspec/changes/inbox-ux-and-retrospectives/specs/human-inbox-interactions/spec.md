# Spec: Human Inbox Interactions

## Purpose

Make human Inbox triage safer and lower-friction by separating steering replies from explicit head-bound decisions, preventing stale or rubber-stamped clicks, and persisting post-merge human-only Handoffs.

## ADDED Requirements

### Requirement: Follow-up replies steer without closing; explicit decision actions close
A User with write or admin Access, or their Manager, SHALL be able to send follow-up replies on an open Escalation or Handoff to clarify or steer the Coordinator or Agent without closing the Message. Only an explicit decision action SHALL close an Escalation or Handoff, and whenever branch state matters, the action SHALL bind to the exact head commit and refuse stale clicks after the branch moves.

#### Scenario: User asks clarifying question on Escalation without closing it
- **WHEN** a User sends a follow-up reply on an open Escalation
- **THEN** the Escalation remains open and the follow-up reply is delivered to the Coordinator or Agent to answer

#### Scenario: Stale decision action is refused after branch head moves
- **WHEN** a User submits a decision action bound to commit `A` after the branch head has moved to commit `B`
- **THEN** the Factory refuses the action and leaves the Handoff or Escalation open for the updated head

### Requirement: Unselected choices, freshness check, and one-at-a-time clearing
The UI SHALL render decision options on Escalations and Handoffs unselected by default, with any Agent or Coordinator recommendation visually marked. The UI and Managers SHALL flag or re-validate open Escalations and Handoffs whose underlying Forge issue or merge request state moved since creation, and SHALL provide a guided one-at-a-time clearing mode ordered by priority.

#### Scenario: Stale Handoff is flagged when Forge state moves
- **WHEN** an open Handoff's underlying merge request receives new commits or closes on the Forge before a User acts on it
- **THEN** the UI and Manager flag the Handoff as stale and prompt re-validation

### Requirement: Durable post-merge Handoffs with mandatory why_only_human
An issue or merge request SHALL be able to declare post-merge human-only actions (such as rotating a production secret), each carrying a mandatory short `why_only_human` justification verified during review. Upon merge, the Factory SHALL persist each declared action as an open Handoff in the Project's human Inbox.

#### Scenario: Post-merge action persists as open Handoff after merge
- **WHEN** a merge request with a reviewed `why_only_human` post-merge action merges
- **THEN** the Factory creates a durable open Handoff in the human Inbox so the action is not lost after the merge request closes
