# Jidoka

A software factory in Rust: runs and watches coding agents across Projects and Hosts through Outposts, and stops the line for a human when it must.

# Working in this repo

## 1. Think before coding

**Don't assume. Don't hide confusion. Surface tradeoffs.**

- State your assumptions explicitly. If uncertain, ask.
- If multiple interpretations exist, present them — don't pick silently.
- If a simpler approach exists, say so. Push back when warranted.
- If something is unclear, stop. Name what's confusing. Ask.

## 2. Simplicity first

**Minimum code that solves the problem. Nothing speculative.**

- No features beyond what was asked.
- No abstractions for single-use code.
- No "flexibility" or "configurability" that wasn't requested.
- No error handling for impossible scenarios.
- If you write 200 lines and it could be 50, rewrite it.

Ask: "Would a senior engineer say this is overcomplicated?" If yes, simplify.

## 3. Surgical changes

**Touch only what you must. Clean up only your own mess.**

- Don't "improve" adjacent code, comments, or formatting.
- Don't refactor things that aren't broken.
- Match existing style, even if you'd do it differently.
- If you notice unrelated dead code, mention it — don't delete it.
- Remove only imports/variables your changes made unused.

The test: every changed line should trace directly to the request.

**A comment earns its place or goes.** Keep only what the code cannot say: why, an invariant, a
non-obvious contract, a hazard. A comment that restates the code, a name, `CONTEXT.md` or an
ADR, narrates history ("previously…", "after review…"), or no longer matches the code only
misleads: delete it from the code you change, and rewrite a needed one in place rather than
append to it. Docs, specs and ADRs follow the same rule: each fact once, where it belongs,
linked elsewhere. Comments, `docs/`, ADRs and `CONTEXT.md` name no issue or PR number, which
goes stale: name the change, the ADR or the term instead (only a change's working files,
its `tasks.md` and `design.md`, may say which issue builds what).

## 4. Goal-driven execution

**Define success criteria. Loop until verified.**

- "Add validation" → "Write tests for invalid inputs, then make them pass."
- "Fix the bug" → "Write a test that reproduces it, then make it pass."
- "Refactor X" → "Ensure tests pass before and after."
- For multi-step work, state the plan up front with a verification checkpoint per step.

**Before calling anything done, find its writer and its caller — not its symbol.** A grep that
finds the table, the field or the function proves only that it exists. Ask instead: what writes
this row, and what reads it? What calls this function outside its own tests? A column with no
writer, a field nothing reads and an accessor nobody calls all compile, pass, and look finished.
Every false "done" in this repo so far has been caught by one of those two questions and by
nothing else.

The same test applies to a claim in a doc or a task: it is a hypothesis until its subject is
grepped for. Prose goes stale silently — a comment describing a schema we removed, or a task
naming a mechanism nothing invokes, reads exactly like one that is still true.

## 5. Use the project's words

**The vocabulary is [`CONTEXT.md`](./CONTEXT.md). Read it before naming anything.**

- Use its terms in code, comments, docs, specs and commit messages. The `_Avoid_` words are
  banned — they are the ones that cause a misreading.
- A new concept gets a term there **in the same change** that introduces it; a renamed one is
  renamed there too. A term whose meaning the code has outgrown is fixed there, not worked around.
- If two things share a word, split them in the glossary first, then in the code.

---

## Commands

`just --list` shows the recipes.

**Rust is built, linted and tested on wrq and nowhere else.** Never run `cargo`, or a recipe below that does (`check`, `test`, `gate`, `itest`, `quint`, `api` and the rest), on your own machine: run `just ci check`, `just ci test '<nextest filterset>'`, `just ci gate`, `just ci itest` or `just ci quint`, which submit the entry of that name in `.wrq.toml` to wrq and run the recipe of the same name in CI's image (`ci/image.Dockerfile`, built with `just ci image <rust>-<revision>`, its tag in `.wrq.toml`). The recipes below are what those jobs run; their descriptions say what each does. A run's whole output is in `tmp/ci-<recipe>.log`.

Tools the recipes call: `cargo-nextest` (0.9.99 or newer), `cargo-llvm-cov`, `cargo-crap`, `jq` and `bun` for `just gate` and `just api`; `quint` for `just quint`; Docker and `hc` for `just itest`; `wrq` for `just quint-wrq`.

- `just check`, `test`, `gate` and `quint` write their whole output to `tmp/<recipe>.log` and print a result line and, on failure, the lines that say why (`just/scripts/quiet.sh`), so a run does not fill an agent's context; read the log for the rest.
- `just check`: format check, then clippy (pedantic + strict, warnings denied). Must pass before every commit.
- `just test`: the suite under nextest; extra arguments go to it, e.g. `just test -E 'test(name)'`.
- `just crap`: the CRAP report. `just crap-baseline` regenerates `.cargo-crap.json`; a function enters the baseline only on purpose, since a function over the threshold (`.cargo-crap.toml`) otherwise fails the gate.
- `just itest`: the few tests that need a system outside the repository: the Postgres engines against a throwaway Postgres in Docker, and the `hc` adapter against the `hc` on this machine. The gate runs none of them: every test in it needs nothing external and stays under 5 s (10 s at most).
- `just layers`: fails when a crate names no layer or depends on a higher one (runs in the gate).
- `just api`: regenerate the Rust that the emitter writes from `api/` into its crate; the gate fails when the committed files are stale.
- `just quint-wrq`: the models' invariants checked over their whole state space on wrq's queue (outside the gate; needs a current `wrq`); a job that pauses at its cap is resumed with the next size up, which is written to the model's `.wrq.toml`).
- `just quint`: the Quint models under `specs/` on the simulator (outside the gate); `bun run check` in `api/` compiles the TypeSpec.
- `just gate`: `check`, `layers`, `api-check` (which needs the npm registry or a warm bun cache), then the suite under coverage, the CRAP gate against `.cargo-crap.json` and the per-function coverage floor (90%). Run it before opening a PR.
  If the coverage floor names a function whose code you did not change, the instrumented build holds stale data: run `cargo llvm-cov clean` once (without `--workspace`, which leaves it) and gate again.

## Conventions

- Scratch files, logs and reference clones live in `./tmp/` (git-ignored), never `/tmp` or the repo root. Empty it of what a task made when the task is done: a copy of the tree with its own `target/` is gigabytes, so review in place and never copy the tree to build it.
- Tee operation logs into `./tmp/`: `set -o pipefail; <cmd> 2>&1 | tee ./tmp/<name>.log | tail -50`.
- JSON through `jq`. Search with `rg -n`, spelling uncertain flags long.
- Commit and push only when asked.
- `lib.rs` and `mod.rs` are imports only: crate attributes and docs, `mod` and `pub mod`, `use` and `pub use`. Code lives in a named module (`port.rs`, `engine.rs`, `suite.rs`), which `lib.rs` re-exports.
