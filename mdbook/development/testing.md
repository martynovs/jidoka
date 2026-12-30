# Building and testing through wrq

After [setting up mise and wrq](./environment.md), run Rust checks from the repository root with `just ci`. The command submits your working tree to wrq and waits for the result. Rust compilation, formatting checks, linting and tests run there, never on your workstation.

## Choose a check

**Before a commit**, check formatting and run Clippy across the workspace, including test targets:

```sh
just ci check
```

**Before a pull request**, run the [quality gates](./quality.md), including the test build
under coverage:

```sh
just ci gate
```

**After changing a Postgres engine**, run ignored integration tests in selected packages
with a fresh Postgres instance:

```sh
just ci itest
```

**After changing a modeled rule**, check [simulation, counterexamples and replay](./models.md):

```sh
just ci quint
```

While changing a rule, give `just ci test` one nonempty [nextest filterset](https://nexte.st/docs/filtersets/). The job supplies `-E`. Quote the expression so your shell passes it as one argument. These examples select the domain package's Pipeline tests or one test by name:

```sh
just ci test 'package(jidoka-domain) & binary(pipeline)'
just ci test 'test(only_an_explicit_done_with_a_known_outcome_moves_a_run)'
```

A successful `check` doesn't execute tests. When changing a return value, include the tests of the code that consumes it.

## Tests with external dependencies

The regular suite exercises SQLite without a database service. `just ci itest` starts Postgres, waits for it to be healthy, then runs ignored tests from both Postgres store packages and both CLI packages. That includes replay tests in those CLI packages, not every model replay.

The `hc` driver tests open real terminals. Neither `just ci itest` nor the gate runs them. A green integration run is not evidence that the terminal adapter works on a particular Host.

## Read a failed job

The command prints the result and selected diagnostics. The local log is `tmp/ci-<recipe>.log`, for example `tmp/ci-test.log`. Copy it before rerunning the same recipe if you need to compare attempts. The next invocation replaces it.

If compilation never starts, check `wrq status` and the job's first error. A timeout applies to execution, not time spent waiting in the queue. Interrupting `just ci` asks wrq to cancel the job.

## How the build runs

`.wrq.toml` selects a job, its limits and the image tag. `ci/compose.yml` runs the job with the checkout copied into `/work`. The build excludes `.git`, local `target/` directories and `tmp/`. Each run gets a fresh target volume; the Cargo registry and compiler cache are shared. A job doesn't write generated files back to your checkout.

To update CI tooling, change `ci/image.Dockerfile` and choose a new image revision.
A maintainer with access to the runner's Docker context builds the image. Replace the
example Rust version with the one in `rust-toolchain.toml` and the final number with an
unused revision:

```sh
just ci image 1.99.1-2
```

In `.wrq.toml`, set `JIDOKA_CI_TAG` in each affected job to the resulting tag, including
the architecture suffix. Existing image tags cannot be reused.

For deployment rather than testing, see [Build the binaries and image](../self-hosting/build.md).
