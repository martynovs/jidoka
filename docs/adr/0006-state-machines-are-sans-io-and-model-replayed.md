# State machines are sans-IO, and a model replay ties each to its Quint model

The decisions of the Factory and the Outpost are pure state machines, `step(state, input)` returning the new state and its outputs, with time and everything else passed in, and they live in the domain and protocol crates. I/O sits behind ports (traits) implemented by the shells: the transport crate, the store engines and the two binaries. Each state machine the docs describe gets a Quint model under `specs/` and a replay of generated executions against the code, run by `just quint` and not by `just gate`, and protocol models, such as the link between a Factory and an Outpost, may also be TLA+; the models live under `specs/<name>/`, each with a `quint.json` naming its replay test, as in the ruex repository.

## Considered Options

Writing the logic against real sockets and stores is faster to start, but a state machine is then testable only with them, and nothing ties it to a model. Checking the models without replaying them leaves the gap between the spec and the code open. The replay needs the Quint CLI, so it stays outside the gate, which only compiles and lints it.

## Revisit when

quint-connect or Quint stops being maintained, or the replay no longer fits beside the gate.
