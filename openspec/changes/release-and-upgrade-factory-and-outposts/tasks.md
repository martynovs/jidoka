# Tasks

## 1. Publish matching builds

- [ ] 1.1 Expose the full embedded commit for both programs and add a release build entry that prepares the local builder for `ci/factory.Dockerfile`, builds the tagged Factory image and packages the Linux and macOS Outposts. Verify all embedded identities and archive targets against one source commit. Document the repeatable build in `mdbook/self-hosting/build.md`.
- [ ] 1.2 Extend `.github/workflows/release-outpost.yml` to publish by commit, validate immutable manifest contents and promote only complete `main` builds. Test missing archives, wrong checksums or commits, a tag build, retry of the same commit and out-of-order publication. Demonstrate the last good selection survives interruption.

## 2. Update admission and recovery

- [ ] 2.1 Implement the sans-IO decision and `specs/upgrade` with simulator, bounded wrq exploration and Rust replay. Witness successful restart, restoration and lost acknowledgement. Mutate build checks, activation fencing and timeout ordering; require each mutant to break its invariant. Document action mapping and limits. Run `just ci quint` and `just quint-wrq`.
- [ ] 2.2 Extend the update records and both Factory stores for immutable selection, guarded activation and idempotent terminal outcomes. Test concurrent updates, registration during preflight, stale results and migration of interrupted legacy requests in store conformance tests.
- [ ] 2.3 Connect the admin UI API and Link to release selection and actual build reporting. Regenerate TypeSpec outputs on wrq. Exercise both buttons and API tests for unauthorized calls, disabled updates, unknown or incompatible builds, a disconnected Outpost, a Link-compatible Outpost without a direct upgrade path, already-current builds, overlapping requests and a changed default between clicks. Document the maintenance refusal and manual procedure.

## 3. Stage and activate outside the running service

- [ ] 3.1 Add the direct-exec Factory script and independent deployment helper under `deploy/`. Wire `JIDOKA_UPDATE_COMMAND` in the image and Compose and Quadlet templates. Test digest mismatch, malformed inputs, timeout before authorization, atomic selection, recreation of only the Factory, readiness failure and restoration. Verify the Factory cannot control the container runtime directly. Document setup and rollback for both templates.
- [ ] 3.2 Adapt `update-outpost-github.sh` to verified per-commit assets and `install-outpost.sh`. Wire `JIDOKA_OUTPOST_UPDATE_COMMAND` and independent recovery into the systemd deployment. Test wrong targets, bad archive contents or checksums, partial copies, a binary that cannot start and successful restoration. Verify both scripts reject invalid inputs with bounded, secret-free diagnostics and nonzero exit. Document installation paths, ownership and recovery.
- [ ] 3.3 Replace premature Factory completion and id-only Outpost restart handling with request-scoped reconciliation. Test through both live update paths across crashes before and after each switch, restart into the old build, a lost report, a stale acknowledgement and failed restoration. Verify durable outcomes, safe retries and accurate UI history. Document how to resolve an indeterminate update.
- [ ] 3.4 Snapshot active Worker, Run and terminal identities and gate acceptance on Link reconciliation. Test HTTP success with a broken Link, a missing original terminal versus a confirmed Run end, bearer refresh, Session continuity, dirty Worktrees, no duplicate Runs and restoration of placement safeguards at the deadline. Verify rollback cannot count a replacement terminal as the original.

## 4. Integration acceptance

- [ ] 4.1 Start with two compatible published builds and the clean-Host mise rehearsal: provision an Agent, then finish a private GitHub issue with Orca, wrq Evidence and merge. On the same Host keep the next Worker active across both Web UI upgrades, verify its original terminal, Session, Leftovers and MCP access, and finish that issue. Repeat from the first build with failed activation and rollback.
- [ ] 4.2 Run the affected tests via `just ci test`, `just ci itest`, `just ci gate` and repeat both model checks against the final implementation. Review until no minor or higher findings remain.
