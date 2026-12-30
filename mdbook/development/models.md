# Quint models and replay

A Quint model describes the states and transitions a rule allows. A replay compares selected observations from those transitions with the Rust implementation. Checking the model alone cannot tell you whether the program follows it.

## Follow one guarantee

Consider a repeated Command. The Outpost must not start a second Agent for it. In `specs/command-lifecycle/`, three files describe how to check that guarantee:

- `command.qnt` defines `StartOnce`, which rejects a repeated entry in the start log.
- `quint.json` names the simulator bounds, invariants, witnesses, mutants and Rust replay target. Setting `DEDUPED` to `false` must break `StartOnce`.
- `.wrq.toml` declares the exhaustive job, including the constraint that bounds the start log and counters. Its model file and invariants must agree with `quint.json`.

The Rust driver is `crates/domain/tests/command_replay.rs`. Read what it compares before extending the rule. For example, a model that treats the start and its record as a single transition cannot establish what happens if the terminal opens and the Outpost crashes before recording it. Check the [driver's retry behavior](../adr/outposts.md#adr-0009) separately.

## Simulate and replay

Run the simulation and replay checks on wrq:

```sh
just ci quint
```

If a check fails, look in `tmp/ci-quint.log` for the model and phase.

- **Invariants** must hold in sampled executions. A witness such as `NeverRefused` must instead produce a violation: this shows that a refusal is reachable.
- **Scenarios** exercise specific orderings when `quint.json` names a scenario file. **Mutants** disable a guard and must violate the named property. A type error doesn't count.
- **Replay** runs the ignored tests in the binary selected by `crate` and `replay`. A model without those fields, such as `run-watchdogs`, has no registered Rust replay.

To isolate the Command replay without running the other models, submit its ignored test binary directly to the same wrq test job:

```sh
wrq run test --no-cache -- 'package(jidoka-domain) & binary(command_replay)' \
  --profile itest --run-ignored only --no-tests=fail
```

A replay covers only what its driver compares. For instance, the merge replay checks reconciliation decisions, while the Mirror replay exercises leases through Git. Neither result establishes the behavior of every external service.

## Exhaust the finite model

To check one model's registered invariants over its bounded state space, submit its own job and keep the ID:

```sh
id=$(wrq submit -f specs/command-lifecycle/.wrq.toml command-lifecycle)
wrq wait --replay "$id"
```

A stop at the time cap is not a pass. If this `small` wrq job reaches its cap, resume it at the next size and wait again:

```sh
wrq tla resume "$id" --size medium
wrq wait --replay "$id"
```

If you abandon the job instead, cancel it:

```sh
wrq cancel "$id"
```

To check **all** registered models, first inspect the queue limits for `small`, `medium` and `big`:

```sh
wrq tla sizes
```

Then submit the models:

```sh
just quint-wrq
```

Only a stop at the time cap triggers a larger size. After wrq accepts the resume, the launcher saves that size in the model's `.wrq.toml`. Review size changes before committing. A stop at `big` or a pause for another reason fails the run. The launcher cancels any unfinished jobs it submitted on exit. See `tmp/quint-wrq.log` for details.

For a counterexample, identify the first bad transition and compare it with the production caller, durable write and recovery path. Reproduce the observable failure in a [focused Rust test](./testing.md#choose-a-check) before calling it an implementation defect.
