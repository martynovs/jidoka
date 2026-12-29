# Proposal

**Next to apply.** Implement this before [starting Workers through the Mirror](../start-workers-through-mirror/proposal.md). This is a priority choice, not a technical dependency.

## Why

Jidoka can simulate, exhaustively check, and replay its Quint models, but the merge work showed that a passing check does not tell us whether the model covers the important boundaries in the implementation. Adopt wrq’s code-first model-improvement workflow so Agents can audit those boundaries and confirm defects before reporting them.

## What Changes

- Adapt wrq’s `tla-model-improve` skill and its relevant command reference into a project-local skill that uses Jidoka’s Quint models, Rust replays, and wrq jobs.
- Require an audit to name the implementation transitions, assumptions, and critical paths; distinguish model drift, a reachable model trace, and a reproduced implementation defect.
- Pilot the skill on the existing merge model and its Factory dispatch and reconciliation paths. Keep only verified improvements, if the pilot finds any.

## Capabilities

### New Capabilities

- `model-improvement-workflow`: A repeatable, evidence-first workflow for auditing a Jidoka model against its implementation and verifying improvements.

### Modified Capabilities

None.

## Impact

- Project-local Agent skill, relevant command reference, and model verification guidance. A pilot may update the targeted Quint model or its Rust replay if the audit establishes a gap.
- No production behavior changes, separate TLA+ rewrite, broad model audit, or dependency on a local wrq checkout.
