# Quality gates, coverage and CRAP

Run the quality gates on wrq before opening a pull request:

```sh
just ci gate
```

Read `tmp/ci-gate.log` from the first failure: later stages may not have run.

## What the gate checks

1. **Formatting and Clippy.** The workspace denies missing public documentation and forbids unsafe code. Clippy warnings fail the build.
2. **[Dependency layers](./crates.md#add-a-dependency).** Every crate needs a recognized layer. Production dependencies cannot point upward.
3. **[Generated API files](./api.md#check-generated-rust).** A fresh generation must match the committed Rust.
4. **Tests under coverage.** `cargo-llvm-cov` runs nextest and writes the line coverage that both remaining checks use.
5. **CRAP and per-function coverage.** The checks below apply independently. Passing one doesn't imply passing the other.

The [Postgres integration tests](./testing.md#tests-with-external-dependencies) and [Quint checks](./models.md) are separate jobs.

## Read a coverage failure

Every measured function needs at least **90% line coverage**. A file average can't compensate for an uncovered function. The report distinguishes a low percentage from missing coverage data.

Look for an untested outcome that a caller can observe: a refused Command, a retry after a disconnect, or a store that has just reopened. If you see no coverage data, check that the test actually reaches the function in the regular suite. An ignored integration test contributes nothing to this run.

`just/gate.justfile` lists exclusions. They include generated code, tests, build scripts, the Postgres store crates and the two CLI `engine.rs` files. The CLI entry points are measured.

## Read a CRAP failure

CRAP combines cyclomatic complexity with the fraction of code left uncovered. The gate compares the result with `.cargo-crap.json`. It rejects a **regressed** entry or a **new** entry above the threshold in `.cargo-crap.toml`, currently **20**.

The failure line names the function, its score, complexity and coverage. If coverage is low, exercise the missing behavior. If coverage is already high, simplify the decisions. For example, separate a pure placement rule from the code that reads Hosts and persists the chosen Worker. Rerun the affected tests before the gate.

The baseline records deliberately accepted exceptions. Regenerating it to clear a failure hides the change under review. A baseline entry never waives the coverage floor.

## Keep a test in the regular suite

Use deterministic inputs and observe state instead of sleeping. The default nextest profile marks a test slow at five seconds and terminates it after two such periods. Reserve external systems for the integration suite; its profile allows three ten-second periods.
