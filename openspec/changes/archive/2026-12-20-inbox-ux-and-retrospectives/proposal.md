# Proposal: Inbox UX and Retrospectives

## Why

Today's Inbox rule ("the first reply closes it") prevents a User from asking a clarifying question or steering an open Escalation or Handoff without closing it; stale Inbox items can waste human attention after Forge state moves; post-merge human-only actions (such as secret rotation) can be forgotten once a merge request closes; and Jidoka's permanent Event store and collected Sessions are not yet mined for missed escalations or high-friction API refusals.

## What Changes

- Change human Inbox reply semantics so follow-up replies on an open Escalation or Handoff steer or clarify without closing the Message, and only an explicit decision action (bound to the exact head commit whenever branch state matters) closes it; update `specs/inbox/inbox.qnt` and `crates/domain::message` together when implemented.
- Require the UI and Managers to render choices unselected with any recommendation marked, flag or re-validate stale Escalations and Handoffs whose Forge state moved since creation, and offer a guided one-at-a-time Inbox clearing mode in priority order.
- Add durable post-merge human-only Handoffs declared on an issue or merge request with a mandatory short `why_only_human` reason verified during review and persisted in the human Inbox upon merge.
- Enforce the API rule that every refusal names the exact valid shape, values, or missing Evidence that passes, and add two offline retrospective analyzers: a Miss Deriver over recorded Factory Events and a Session refusal-friction miner over collected Sessions (ADR 0020).

## Capabilities

### New Capabilities
- `human-inbox-interactions`: Non-closing follow-up replies, explicit head-bound decision actions, unselected choices with marked recommendations, stale-Inbox freshness checks, guided one-at-a-time clearing, and durable post-merge `why_only_human` Handoffs.
- `retrospective-analyzers`: Actionable refusal messages ("every refusal carries what passes"), offline Miss Deriver over recorded Events, and offline Session refusal-friction miner over collected Sessions.

### Modified Capabilities

## Impact

- `mdbook/glossary.md`, `mdbook/events/handling.md#the-human-inbox`, and `mdbook/events/usage.md#retention-and-retrospectives` (already updated).
- `specs/inbox/inbox.qnt` and `crates/domain::message` + `crates/domain/tests/message_replay.rs` (must be updated together to preserve Quint replay).
- Factory UI/API, Manager tools, and offline retrospective tooling.
