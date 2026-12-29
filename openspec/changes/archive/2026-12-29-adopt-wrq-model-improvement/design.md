# Design

## Context

`specs/` registers models for simulation and exhaustive wrq checks; matching Rust replays live alongside the implementation tests. The merge model already separates Factory decisions, native writes, and Forge observations, and includes deterministic race and recovery scenarios. The wrq source skill combines an implementation audit, counterexample triage, and promotion criteria, but its command reference assumes wrq’s own `models/` and `just tla-*` recipes.

## Goals / Non-Goals

**Goals:** Make the workflow usable from Jidoka alone and validate it with a bounded audit that exercises its classification and reporting rules.

**Non-goals:** Add a general runner, change the existing recipes, or require TLA+ twins for Quint models.

## Decisions

- Use a single repository-local skill at `.agents/skills/tla-model-improve/SKILL.md` and a Jidoka-specific reference. Record the source revision of wrq’s `.agents/skills/tla-model-improve` and retain applicable attribution. Adapt commands instead of copying wrq-specific paths, Rust crates, or scripts.
- Build the audit around exact production transitions and their observable outcomes. Keep the audit brief, logs, counterexamples, and scratch model variants under `tmp/model-audit/<target>/`. Keep the model’s full registered safety invariants enabled for the exhaustive check; check critical paths separately with deterministic runs or witnesses. Use mutants where they show that an invariant can actually fail.
- Document the narrow paths already available: targeted `quint typecheck`, `quint test`, and `quint run`; `wrq submit -f specs/<model>/.wrq.toml <job>` and `wrq wait`; and the registered Rust replay or focused reproduction on wrq. Use `just ci quint` for a full model verification when warranted, not as the default audit loop.
- Pilot on the merge Intent path linking `specs/merge/` to the Factory poller, both stores’ progress fences where relevant, and the domain reconciliation replay. Trace one authority-loss or delayed-observation interleaving from live code to a scenario and a verification result. A clean audit is acceptable; do not manufacture a fix. Report any independently reproduced production defect separately.

## Risks / Trade-offs

- An exhaustive pass says nothing about an omitted transition. Require explicit implementation-to-model coverage and make clear that the merge replay covers reconciliation decisions, not the entire Forge interaction.
- Copying wrq-specific commands would make the skill brittle. Verify the commands used by the pilot from Jidoka and avoid links or execution paths that require a sibling checkout.
