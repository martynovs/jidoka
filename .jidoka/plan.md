# Plan: rotate the Outpost's secret seed like the Factory's (issue #2)

## What is asked

The Factory takes `JIDOKA_SECRET_SEED` and `JIDOKA_SECRET_SEED_PREVIOUS`. At start it seals every secret it holds under the current
seed again (`Vault::rewrap` through `Registry::rewrap_secrets`), so an old seed can be dropped afterwards. The Outpost seals its link key
(`outpost/node_key`) under a single `JIDOKA_OUTPOST_SECRET_SEED`. It is to get `JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS`, which opens what an
old seed sealed, and it is to write the key again under the current seed. Follow the Factory, add tests, and update
`docs/architecture.md`.

## How the Factory does it (what to copy)

- `crates/factory-cli/src/app.rs:70-80`: `secret_seed` and `secret_seed_previous: Vec<Secret>` (`value_delimiter = ','`,
  `hide_env_values = true`).
- `crates/factory-cli/src/app.rs:306-335`: `vault_of` builds `Seed::new(current, then previous…)`, and `rotate_secrets` runs
  `store.rewrap_secrets(vault.current(), &|name, sealed| vault.rewrap(name, sealed))` on a blocking thread and logs the count.
- `crates/factory-store/src/registry.rs:138-147`: the port method `rewrap_secrets`. Both engines implement it in one transaction:
  `SELECT … FROM secrets WHERE key <> current`, rewrap each, write each back (`factory-store-sqlite/src/registry.rs:224`,
  `factory-store-pg/src/registry.rs:222`).
- `crates/secrets` needs no change. `Seed` already takes several seeds with the first one current, and `Vault::rewrap` already exists.

## The change

### 1. `crates/outpost-store` (the port)

- `src/secrets.rs`: add to `Secrets` the same method with the same doc as the Factory's:
  ```rust
  /// Seal again every secret that is not sealed under the key-encryption key `current`, as `rewrap` says, all together. How many.
  ///
  /// # Errors
  /// [`Error::Storage`] when the database fails or `rewrap` does: nothing is changed then.
  fn rewrap_secrets(
      &self,
      current: &str,
      rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, SecretError>,
  ) -> Result<usize, Error>;
  ```
- `src/lib.rs`: `pub use jidoka_secrets::{Error as SecretError, Sealed};`, as `factory-store/src/lib.rs:19` does. The conformance crate
  depends only on `jidoka-outpost-store` and needs the error for its failing `rewrap`.
- `src/port.rs`: forward `rewrap_secrets` in `impl Secrets for Dynamic`.

### 2. `crates/outpost-store-sqlite` and `crates/outpost-store-pg` (the engines)

- `src/secrets.rs` in each: implement `rewrap_secrets` like the Factory engine of the same kind. Do it in one `self.transact(...)`:
  select `name, key, wrapped, nonce, ciphertext, last_four FROM secrets WHERE key <> current ORDER BY name`, call `rewrap` on each,
  `UPDATE secrets SET key, wrapped, nonce, ciphertext, last_four WHERE name = …`, and return the count. Map a failing `rewrap` to
  `Error::Storage("the secret {name} could not be sealed again: {error}")`.
- `src/engine.rs` in each: `transact` is private to `engine`. Make it `pub(crate)` (`lock` already is) so `secrets.rs` can call it.
- The code that reads a row into `Sealed` is now in `secret` and in `rewrap_secrets`. Pull it into one small `sealed_of(row, from)`
  helper in each `secrets.rs`, as the Factory engines have. Add the helper only if it keeps the code shorter.

### 3. `crates/outpost-cli` (the Outpost)

- `src/app.rs`, `Run`: add after `secret_seed`:
  ```rust
  /// The seeds that the key was sealed under before (comma separated): kept until it is sealed under the current one, which it is at start.
  #[arg(long, env = "JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS", hide_env_values = true, value_delimiter = ',')]
  pub secret_seed_previous: Vec<jidoka_secrets::Secret>,
  ```
  Also amend the doc of `secret_seed` where it says "the same seed opens it at every other": the key now opens under that seed or a
  previous one.
- `src/app.rs`, `run_agents`, the `let key = { … }` block: build the `Seed` from `once(secret_seed).chain(secret_seed_previous)`. In
  the same `spawn_blocking`, first run
  `store.rewrap_secrets(vault.current(), &|name, sealed| vault.rewrap(name, sealed))?`, log
  `tracing::info!(count, "secrets were sealed under the current key")` when `count > 0`, and then run `identity::node_key` as now.
  `identity.rs` stays as it is.
- One deliberate difference from the Factory: a failed rotation **ends the start** with its error (`?`); the Factory logs it and goes
  on. The Factory holds many independent tokens, and one lost token should not stop it. The Outpost holds one secret, its link key. A
  key that no given seed opens fails `node_key` right after anyway, and the rotation's error names the secret and says "unknown key",
  which says more than `node_key`'s error. A DB failure fails `node_key` too.
- No check like the Factory's "previous needs current": the Outpost's `--secret-seed` is required already.

### 4. Docs

- `docs/architecture.md:82`: replace "(`outpost/node_key`, under `JIDOKA_OUTPOST_SECRET_SEED`, which takes one seed: there is no
  rotation for the Outpost yet), so its endpoint id stays the same as long as its database does and the same seed is given" with this.
  The key is sealed under `JIDOKA_OUTPOST_SECRET_SEED`, and the seeds it replaced go in `JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS`. At
  start the Outpost seals the key under the current seed again, so an old seed can be dropped after one start. A key that no given seed
  opens stops the start. The endpoint id stays the same as long as the database does and a seed the key is sealed under is given. Add
  `JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS` to the list of variables in the same paragraph. Name no issue number in the doc.
- `CONTEXT.md`: no new term. The Factory's seeds are not glossary terms either.
- `docs/self-hosting.md:45`: leave it alone. It shows a first start, and the issue names only `architecture.md`.

## Tests

1. **Conformance**: `crates/outpost-store-conformance/src/suite.rs`. Add `a_secret_is_sealed_again_under_the_current_key_all_together`
   and call it from `conformance`. Mirror `factory-store-conformance/src/suite.rs:944-985`:
   - keep `outpost/node_key` under `k1` and `another` under `k2`.
   - `rewrap_secrets("k2", wrap_again)` returns 1. The node key is now under `k2`, with `wrapped` changed and `ciphertext` as it was.
     A second call returns 0.
   - Keep two more secrets under `k1` (or use fresh names) with a `rewrap` that fails for one of them. The call errs, and the one that
     was rewrapped first is still under `k1`: nothing changed.

   The SQLite run is in the gate (`crates/outpost-store-sqlite/tests`). The Postgres run is in `just ci itest`
   (`crates/outpost-store-pg/tests`).
2. **The Outpost at start**: `crates/outpost-cli/tests/cli.rs`, a new `#[test]` next to
   `what_the_flags_of_run_say_the_environment_can_say_too`, run through the binary with the environment. `run --once` makes the key
   before it parses `JIDOKA_OUTPOST_FACTORY`, so a factory id of `"not an endpoint id"` stops the run right after the rotation.
   - Make the key in `outpost.db` under `OLD`: `identity::node_key(&Sqlite::open(db), &vault_of(&[OLD]))`, and note its `public()`.
   - Run with `JIDOKA_OUTPOST_SECRET_SEED=NEW` and nothing previous. It fails, and stderr is not about the factory id: the key does not
     open.
   - Run with `JIDOKA_OUTPOST_SECRET_SEED=NEW` and `JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS=OLD`. It goes as far as "not an endpoint id".
   - The kept `outpost/node_key` now has `key == vault_of(&[NEW]).current()`. `node_key` with `NEW` alone opens it, and the public key is
     the same as before, so the endpoint id survived.

   Set `JIDOKA_OUTPOST_MCP_BIND` (or give a program after `--`), as the existing env test does. Without one, `run_agents` refuses the
   start before it opens the store. This test shows both the env variable and the write. `jidoka-outpost-store-sqlite` and
   `jidoka-secrets` are already dependencies of `outpost-cli`.
3. Nothing in `crates/secrets`: `Seed` with several seeds and `Vault::rewrap` are tested in `crates/secrets/tests/vault.rs:86`.

Run: `just ci test 'package(jidoka-outpost-store-sqlite) | package(jidoka-outpost-cli)'`, then `just ci itest` for Postgres, then
`just ci gate`.

## Crates and files touched

- `crates/outpost-store`: `src/secrets.rs`, `src/lib.rs`, `src/port.rs`
- `crates/outpost-store-sqlite`: `src/secrets.rs`, `src/engine.rs` (`transact` visibility)
- `crates/outpost-store-pg`: `src/secrets.rs`, `src/engine.rs` (`transact` visibility)
- `crates/outpost-store-conformance`: `src/suite.rs`
- `crates/outpost-cli`: `src/app.rs`, `tests/cli.rs`
- `docs/architecture.md`

No change to `crates/secrets`, `crates/factory-*`, `api/`, `specs/` or the layers.

## What I am unsure of

- **Where the write lives.** I mirrored the Factory with a store-wide `rewrap_secrets`. The smaller alternative: `node_key` checks
  `sealed.key != vault.current()` and writes `vault.rewrap(NAME, &sealed)` through a new `replace_secret(name, sealed)` (one `UPDATE`
  per engine, no transaction, no closure). That is fewer lines, but it gives the two stores different contracts for the same thing,
  and the issue says "follow how the Factory does it". If the reviewer prefers less code, this is the switch to make.
- **Fail or log.** Above, a failed rotation ends the Outpost's start, unlike the Factory. I argue that this is right for a single
  secret, but it is a choice.
- **Two Outposts on one database** rotating at once: SQLite's `transact` is `Immediate`, and Postgres takes its advisory lock. The
  second one finds nothing under the old key and returns 0. A rewrap keeps the data key and the ciphertext, so either writer's result
  opens the same way. I see no race to handle.
- The Postgres engine is outside the gate's coverage and CRAP (`just/gate.justfile:12`), so it is checked only by `just ci itest`. Run
  it.
