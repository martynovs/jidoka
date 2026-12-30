# Jidoka

A software factory in Rust: runs and watches coding agents across Projects and Hosts through Outposts, and stops the line for a human when it must.

**Read first:** [Architecture](./mdbook/architecture.md) and [Glossary](./mdbook/glossary.md).
Use the [book contents](./mdbook/SUMMARY.md) to find detailed behavior by topic.

## Before editing

- State assumptions and tradeoffs. If the code and docs leave a material choice open, ask. Push back when a simpler approach works.
- For multi-step work, state the plan and a verification checkpoint per step. Turn each requested behavior into a check.
- Use the glossary's terms in code, comments, docs, specs and commit messages. Never use its `_Avoid_` words for those concepts. Define, split or rename terms in the glossary first, in the same change as the code.

## Keep changes surgical

- Implement only what was asked. Match existing style. Avoid speculative abstractions, unrelated refactors and formatting churn. Remove what your change makes obsolete; report unrelated dead code without deleting it.
- Keep `lib.rs` and `mod.rs` to attributes, docs, module declarations, imports and re-exports. Put behavior in named modules. Follow the [crate boundaries](./mdbook/development/crates.md).
- Comments explain a reason, invariant, contract or hazard. Correct misleading comments in place. Record each fact once and link to it elsewhere.
- Keep issue and PR numbers out of comments and the handbook, including ADRs. Name the change, decision or term instead. Only a change's working files (`tasks.md` and `design.md`) may say which issue builds what.

## Verify before reporting

- Find the writer and the production caller. Trace how the result is consumed, not just where it's declared or tested. Check every claim in docs and tasks against the implementation.
- For a bug, reproduce it with a test before fixing it. For validation, exercise invalid inputs. For refactors, preserve behavior and verify it.
- **Rust runs only on wrq.** Never run Cargo or Rust recipes locally. Use [the queue commands](./mdbook/development/testing.md). `just ci check` must pass before every commit; run [the gate](./mdbook/development/quality.md) with `just ci gate` before opening a PR.
- For modeled behavior, follow [Quint models and replay](./mdbook/development/models.md). For wire changes, follow [API code generation](./mdbook/development/api.md).
- For decisions and diagrams, follow [C4 and anchr](./mdbook/development/architecture.md). For book changes, [build and preview the handbook](./mdbook/handbook.md).

## Working conventions

- [Set up mise](./mdbook/development/environment.md). Use `just --list` to discover recipes. Search with `rg -n`, spell uncertain flags long and parse JSON with `jq`.
- Keep scratch files, logs and reference clones in `./tmp/`, never `/tmp` or the repository root. Review in place; don't copy the tree to build it. Remove your scratch files when done.
- For operation logs: `set -o pipefail; <cmd> 2>&1 | tee ./tmp/<name>.log | tail -50`.
- Commit and push only when asked.
