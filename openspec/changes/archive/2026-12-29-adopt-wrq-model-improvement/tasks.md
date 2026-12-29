# Tasks

## 1. Adapt the skill

- [x] 1.1 Add the project-local `tla-model-improve` skill with source attribution, code-to-model mapping, assumptions, scenario coverage, counterexample classification, and criteria for promoting verified changes.
- [x] 1.2 Add its Jidoka command reference for targeted Quint checks, exhaustive wrq submission and verdicts, the registered Rust replay, and focused implementation reproductions. Check that the instructions work without the wrq source checkout and keep scratch output under `tmp/`.

## 2. Run the merge pilot

- [x] 2.1 Follow the skill on the existing merge Intent model. Map one late-write or delayed-observation interleaving from the Factory poller and its progress fence to the model and deterministic coverage. Record omissions and the scope of the Rust replay.
- [x] 2.2 Verify the pilot with the model’s focused scenario and simulation checks, exhaustive wrq job, and reconciliation replay. Keep a model or replay change only if the audit establishes a gap and the change is verified. Record reproduced production defects separately, with the focused wrq test that reproduces them.
- [x] 2.3 Review the adaptation and pilot for command portability and faithful coverage; fix and re-review until no minor-or-higher findings remain.

## Pilot evidence

[`lateReceiptCannotOverwriteSuccessorWaitTest`](../../../specs/merge/merge_scenarios.qnt) covers a displaced poll receiving success, then trying to save its receipt after its successor commits an unconfirmed-source Wait. In production, `save_wait` and `confirm_receipt` each call the version-checked `save_merge` in both stores. The model combines reconciliation and the Wait; it omits the window between the separate Handoff write and the Wait commit. The Handoff alone does not advance the version.

- **Deterministic scenario:** Passed. Removing only the Wait's version invalidation in a scratch model made the scenario accept the stale receipt and fail. No production defect was reproduced.
- **Simulation:** Passed with the registered invariants over 20,000 sampled traces.
- **Exhaustive wrq check:** All 9 registered invariants passed across 332,392 reachable states in the configured finite model. The stale-receipt fence is exercised by the deterministic scenario, not by a dedicated invariant.
- **Rust replay:** Passed on wrq. It compares reconciliation decisions for sampled Forge observations; it does not guarantee every observation case was sampled or exercise claim loss, the native write, or either store's transaction.
