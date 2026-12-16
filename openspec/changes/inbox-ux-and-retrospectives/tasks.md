# Tasks: Inbox UX and Retrospectives

## 1. Human Inbox Interactions
- [ ] 1.1 Update `specs/inbox/inbox.qnt`, `crates/domain::message`, and `crates/domain/tests/message_replay.rs` together to distinguish non-closing follow-up replies from explicit decision actions (with head-commit binding).
- [ ] 1.2 Add UI and Manager support for unselected choices with marked recommendations, stale-Inbox freshness checks, and guided one-at-a-time clearing.
- [ ] 1.3 Add `why_only_human` post-merge action schema, review verification, and post-merge Handoff creation in Factory merge handling.

## 2. Retrospective Analyzers
- [ ] 2.1 Audit all Factory and Outpost refusal messages so every refusal states the exact valid shape, values, or missing Evidence that passes.
- [ ] 2.2 Implement offline read-only Miss Deriver over recorded Factory Events.
- [ ] 2.3 Implement offline read-only Session refusal-friction miner over collected Sessions (ADR 0020).
