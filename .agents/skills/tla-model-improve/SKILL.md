---
name: tla-model-improve
description: Audit a Jidoka Quint model against Rust, investigate a protocol race or crash window, or replay a model counterexample against the implementation.
license: MIT
---

# Improve a protocol model

Adapted from [wrq’s `tla-model-improve`](https://github.com/martynovs/wrq/tree/c777000074e1eaf259b99b467133c51c165c2d6b/.agents/skills/tla-model-improve). See [LICENSE](LICENSE).

## 1. Map the protocol

Pick one model and one guarantee at risk. Read the model registration in `specs/`, its deterministic scenarios and Rust replay, and the relevant production caller, writer, and recovery path. For a suspected race without a model, start by mapping the implementation boundary rather than creating a repository-wide model.

Write an audit brief under `tmp/model-audit/<target>/`. For each scenario, record the implementation and model locations, the expected outcome, and the fault or ordering that can trigger it. Separate observations, external effects, and durable writes where the implementation allows interleaving. Record assumptions and omitted behavior; call out any transition that the current model cannot represent or reach. End this step with a code-to-model map and a proposed check for every in-scope scenario.

## 2. Check the boundaries

Use [Jidoka’s verification commands](references/jidoka.md). Explore with scratch variants; keep the registered safety invariants enabled for the exhaustive check. Exercise each critical ordering with a deterministic scenario or a witness. When a check might pass vacuously, disable the relevant guard in a scratch variant and verify that the intended property fails at the expected step, rather than at setup. End with a reachability result and a safety verdict, or name the exact assumption or cap that prevents one.

## 3. Classify each counterexample

Trace back from the first bad state to the triggering transition. Compare the trace with the caller, the writer, and compensating guards such as version checks, deduplication, and recovery reads.

- **Model or property mismatch:** The implementation prevents the transition, or the outcome is allowed. Cite the controlling guard or contract before correcting the model or property.
- **Implementation candidate:** The code admits the trace and violates a guarantee. Try a focused test through the actual implementation on wrq. If a safeguard masks the effect or the test environment cannot trigger it, name that limit and leave the defect unconfirmed.
- **Reproduced:** A focused wrq test produces the wrong observable outcome through the implementation. Record the test and the violated guarantee separately from the model result.

End with a classification and its evidence for every counterexample. A mutant or a model trace alone is not an implementation reproduction.

## 4. Promote verified changes

Keep only changes justified by the audit. Retain the focused scenario or witness and update replay coverage if the changed transition belongs to its projection. Recheck the affected model and implementation after the final edit. A clean audit does not require an edit.

Report separately: which orderings were reached, what the exhaustive finite-model check established, what the Rust replay compared, and any unmodeled behavior or check that did not finish. Only call a check passed if its verdict establishes that result.
