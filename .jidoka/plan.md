# Plan: archive completed OpenSpec changes, verify Quint models

## What I found

- `openspec/changes/` holds exactly the 10 directories of the issue, plus `archive/` (which holds only `.gitkeep`). Each has `proposal.md`, `design.md`, `tasks.md` and `specs/`.
- Nothing outside `openspec/changes/` names any of the 10 by path (`rg -n --fixed-strings <name>` over the tree, excluding `target/`, `tmp/`: no hits). The `openspec/changes/...` paths in `docs/research/*.md` point at the *bosun* and *ruex* repos, not this one: **leave them alone**.
- Only 2 relative links sit inside the moved files, both to ADRs, and both go one level deeper after the move:
  - `outpost-mirror-and-bundle-mcp/design.md:3` `../../../docs/adr/0017-...md`
  - `outpost-enrolment-codes/design.md:3` `../../../docs/adr/0019-...md`
  Each needs a fourth `../`.
- Baseline: `just ci quint` already **passes** on this branch (274 s, `tmp/ci-quint-baseline.log`). No model or replay drift now; the move touches no `specs/` or `crates/`.

## The change (docs/openspec only; no crate touched)

1. `git mv openspec/changes/<name> openspec/changes/archive/<DATE>-<name>` for each of the 10.
   - Name: use the OpenSpec archive convention, `YYYY-MM-DD-<name>`, with the date of the archiving (2026-12-20 unless the developer runs it later). It is the form the sibling repos use, and the one `docs/research/terminal-drivers.md` cites (`archive/2026-11-13-hc-runner`). The issue says only "into `archive/`", so a bare name would also satisfy it; I recommend the dated one. Keep `archive/.gitkeep`.
2. In the two `design.md` files above, change `../../../docs/adr/` to `../../../../docs/adr/` (`Edit`, one site each).
3. Re-run the link check: every `](…)` relative link under `openspec/` must resolve (a small `jq`-free shell loop or `rg -n '\]\(\.\./' openspec` plus `test -e`). Nothing else expected.
4. Do not edit the delta specs, `tasks.md` checkboxes or `openspec/specs/`.

## Verification

- `ls openspec/changes` prints only `archive`.
- `git status` shows 10 directories as renames (R), no content change except the two link lines.
- `just ci quint` passes (already does at baseline; re-run after the move to prove it).
- `just ci gate` passes. Not run by me; it touches no Rust, so expect green, but it is an acceptance criterion and must run (≤ 40 min job).
- No new tests: this is a file move, with no behaviour to test.

## Things I am unsure of (flag to the reviewer / Coordinator)

1. **Unchecked tasks.** Four of the "completed" changes still have unchecked `- [ ]` items in `tasks.md`: `factory-placement-and-forge-polling` (3), `inbox-ux-and-retrospectives` (6), `outpost-run-hardening` (10), `role-boundaries-and-briefs` (6). Some are visibly done in the code (e.g. read-only Role launch flags, commit 666ce1a); others (Host vitals, spin-loop breaker, Miss Deriver) I did not check. The issue says archive all 10, so the plan does; I'd leave the checkboxes alone (a surgical move) and say in the PR body that they are stale or unfinished. If the Coordinator wants them verified first, that is a separate issue.
2. **Delta specs were never synced.** The changes' `specs/` deltas (e.g. `agent-kinds`, `outpost-run-watchdogs`) are not in `openspec/specs/` (which holds 11 other capability specs). `openspec archive` would normally merge them. The issue does not ask for it, so out of scope here; worth a follow-up if `openspec/specs/` is meant to be the live truth.
3. **Quint drift** is none now, but the fix path if the re-run fails would be in `specs/<model>/` and `crates/domain/tests/*_replay.rs`; nothing in this change should cause it.

## Out of scope

Editing delta specs or tasks, syncing `openspec/specs/`, finishing unchecked tasks, touching `docs/research/` paths that cite other repos.
