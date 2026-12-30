# Crates and dependency rules

Start with the decision or effect you want to change. For example, the rule that a Worker may start only once belongs in `domain`. Recording that start belongs in the Outpost store. Opening the terminal belongs in the driver. The [Outpost](../architecture.md#inside-an-outpost) calls them in order.

## Find the owning crate

These are directory names under `crates/`. Cargo package names add `jidoka-`: for example, `crates/factory-cli` is the package `jidoka-factory-cli`, which builds the `jidoka-factory` binary.

The layers, from lowest to highest, are:

1. **`domain`** holds pure decisions shared by the Factory and Outpost. Pass time and observations in as data.
2. **`protocol`** contains `contract` and `protocol`, the generated [UI API and Outpost Link](./api.md) types and calls.
3. **`transport`** carries an irpc service over iroh without interpreting its messages.
4. **`services`** defines ports and implements them:
   - **Identity:** `auth`, `auth-forge` and `auth-passkey` handle Sign-in and Access. `secrets` protects stored secrets.
   - **Forge:** `forge` defines the interface. `forge-github`, `forge-gitlab` and `forge-forgejo` implement it. Forgejo and Gitea share an adapter.
   - **Persistence:** `factory-store` and `outpost-store` each have `-sqlite` and `-pg` implementations that persist state and Events together.
   - **Terminals:** `outpost-driver` controls terminals and observes Agent Runs.
5. **`process`** wires the services into the [running programs](../architecture.md#programs-and-stores) in `factory-cli` and `outpost-cli`.
6. **`tooling`** provides test doubles in `testkit` and shared checks in `forge-conformance`, `factory-store-conformance` and `outpost-store-conformance`.

## Add a dependency

The workspace includes `crates/*`. Declare the layer in each new crate's `Cargo.toml`, for example:

```toml
[package.metadata.jidoka]
layer = "services"
```

The [gate](./quality.md) reads Cargo metadata and rejects missing or unknown layers. A normal or build dependency may point only to the same layer or a lower one. Dev-dependencies are exempt, so a SQLite implementation can use its store's conformance suite in tests without making production code depend on `tooling`.

If a lower layer needs an observation from a higher one, pass the observation into the rule or define a port that the higher layer implements. Keep `lib.rs` and `mod.rs` for module declarations, imports, re-exports, attributes and documentation. Put behavior in named modules.

## Change a stored rule

Trace both the writer and the reader. For a new store operation, start with the port, exercise the behavior in the shared conformance suite, and implement it for SQLite and Postgres. Check that the caller uses the returned state after a restart. Run the [store tests](./testing.md#tests-with-external-dependencies) as well as the tests of the rule itself.
