# Pipelines and recovery

## The Pipeline of an issue lives in the Factory; labels on the Forge are output only

#### `adr-0003`

The Factory stores each issue's Pipeline, Steps and final state in its database. It publishes configured labels on the Forge. Only a User in the UI or a Manager can change an assigned Pipeline.

[Triage](../work/issues.md#triage) can consider labels when deciding whether to assign a Pipeline and which one. Using labels as the record would save the Factory a separate store of Pipeline state, but an ordinary label edit could silently change what runs. Revisit if Users need to select or change a Pipeline directly on the Forge.

## Only an explicit done event advances a Pipeline

#### `adr-0004`

A Pipeline advances only on a [done Event](../work/pipeline.md#who-marks-a-step-done) with an outcome. It comes from the performing Agent, a person or their Manager, or the Factory or Outpost that performed a mechanical Job. The Coordinator can mark an optional Step as not run but cannot decide another Agent's verdict.

Inferring an outcome from a review comment or merge request state would hardcode each Role's logic in the Factory. Letting the Coordinator substitute for a stalled Agent would give the verdict to someone who did not do the work. A clean exit without done or a Message sends a Decision request to the Coordinator. A crash or silence is a Failure. Revisit if a Role cannot report done but produces an equally unambiguous outcome.

## A done carries typed Findings, and a Step may gate its outcome on them

#### `adr-0013`

Only an [explicit done](./pipelines.md#adr-0004) advances the Pipeline. It may carry Findings, each with one or more categories, a severity, a location, the problem and a proposed fix. The Factory stores each Finding separately. On a Step with a [gate](../work/pipeline.md#findings-and-gates), the Factory determines the outcome: any blocking Finding requires changes. The gate sets the lowest blocking severity by category and a default for other categories. The strictest applicable threshold wins. Without a gate, the Agent chooses the outcome.

Prose alone cannot be counted reliably and lets a reviewer approve work while reporting blocking defects. A universal gate would impose review rules on Steps that need the Agent's judgement. Revisit if Findings prove too noisy to count or a gate needs more than severity.

## A done carries Evidence of the wrq jobs the Project requires

#### `adr-0018`

The Factory verifies [Evidence directly with wrq](../work/pipeline.md#evidence-from-wrq). A name alone cannot show that a wrq job ran. Taking the Outpost's word would let a compromised Outpost vouch for work it never ran. Forge checks cannot substitute for Evidence.

Evidence has no expiry. The [merge requirements](../work/pipeline.md#merge-requirements) distinguish what was tested from which commit was approved. Revisit if wrq cannot authenticate the Factory or a Pipeline needs Evidence from another source.

## State and its Events are written together, in the Factory and in each Outpost, and reconciled by cursors

#### `adr-0007`

The Factory and each Outpost keep separate SQLite or Postgres databases. Each commits the state and Events from one `step` in one transaction. An Outpost records Events as they happen on the Host, even while disconnected. Undelivered Events survive restarts. Both sides [resume after the last acknowledged Event](../architecture.md#programs-and-stores).

Event sourcing would require projections, replay and support for old Event formats. A Factory-only store would lose undelivered Events on an Outpost restart. Instead, each Outpost needs a database to maintain and a reconciliation protocol to model and test. Revisit if the store proves too heavy for Users' machines.

## State machines are sans-IO, and a model replay ties each to its Quint model

#### `adr-0006`

Factory and Outpost decisions belong in pure state machines in the domain and protocol crates. `step(state, input)` takes time and all other inputs explicitly and returns new state and outputs. The transport crate, store engines and binaries implement I/O behind traits. Each documented machine needs a Quint model and a Rust replay named in `quint.json`. Protocols may also use TLA+.

Embedding sockets and stores in the decision logic would make tests depend on live services. Checking the model alone would miss differences in the code. [Replay](../development/models.md) compares the two and needs the Quint CLI, so it runs separately from the gate. Revisit if Quint or quint-connect loses maintenance or replay no longer fits alongside the gate.
