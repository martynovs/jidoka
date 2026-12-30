# Tasks

## 1. Factory pins and placement

- [x] 1.1 Add Factory-admin configuration for exact versions and approved mise identifiers for all six Agent kinds. Persist it in both Factory stores. Test invalid versions, removal, unauthorized changes and Project settings that attempt to override pins. Document the configuration and prerequisites in `mdbook/self-hosting/outpost.md`.
- [x] 1.2 Add the authenticated pin read, revision-bound advertisements and start authorization to TypeSpec and regenerate Rust on wrq. Exercise the live Factory placement and claim paths with a changed pin, an old advertisement, an explicit Host capability and a Manager-only Outpost. Verify no stale choice can start and document Link compatibility.

## 2. Provisioning decisions and Host Failures

- [x] 2.1 Implement the sans-IO decision and `specs/provisioning` together. Register simulator, bounded wrq exploration and Rust replay including crash boundaries, delayed verification, supersession, two faults and retries. Require recovery witnesses and mutants for stale authorization, premature clear and duplicate launch. Map guards and exclusions to the implementation and run `just ci quint` and `just quint-wrq`.
- [x] 2.2 Wire typed provisioning Events through durable reporting and Factory ingestion into distinct installation and CLI Causes. Test duration, versions, tool, file, missing flag, redaction, duplicate delivery, the resulting Wait, unaffected kinds, no Worker replacement and recovery without clearing unrelated faults. Document Event and Failure behavior in `mdbook/events/recovery.md#provisioning-on-a-host`.
- [x] 2.3 Carry verified Project attribution into Alert delivery. Exercise two Projects with file failures on one Host: one open Failure, Alerts in the Outpost's Inbox and each affected Project's human and Coordinator Inboxes, no cross-Project file details and no premature resolution.

## 3. Verified Agent installations

- [x] 3.1 Render isolated toolchains and preserve mise-generated locks across retries and restart. Test concurrent installs, wrong versions, lock drift, missing mise and interruption before publication. Verify no Worktree input or Outpost secret reaches the installer.
- [x] 3.2 Verify absolute binaries, versions and exact required options against each kind's launch arguments. Exercise failed help, misleading option prefixes, a changed executable, unsupported Freehand `read_only` and a missing restriction. Demonstrate clean installation of Claude Code, Codex, Pi, `agy`, OpenCode and Freehand with real mise; record working mappings in the self-hosting guide.
- [x] 3.3 Replace live `PATH` discovery in startup, advertisement, capability filtering, `agy` probes and launch. Test pin changes mid-install, a conflicting executable, absent pins and existing Runs. Confirm a Manager-only Outpost still works without mise.

## 4. Worktree preparation and Run admission

- [x] 4.1 Add the terminal preparation helper and extend the private pending-open file. Test through a claimed Command that configuration, hooks and tools run as the Agents' user before Run credentials are issued, a Worktree without configuration starts, a failed install cannot use a local substitute, and an explicit program cannot bypass preparation.
- [x] 4.2 Register bounded preparation and gate silence checks, Run reporting and watchdogs on confirmed launch. Test a long source build, refusal and an unresolved timeout past silence and replacement thresholds. Distinguish late install success from a lost start acknowledgement. Verify no false Failure, replacement or duplicate launch. Refuse a changed review head or a hook dirtying a tracked file without moving `HEAD`, preserving Leftovers.
- [x] 4.3 Reconcile interrupted preparation and adoption in Orca and hc. Test lost acknowledgements, obsolete claims, a failed retry followed by recovery and a resumed Session with a changed tool version. Verify one Run, intact Leftovers and no repeated setup inside an active terminal. Document migration and rollback.

## 5. Integration acceptance

- [ ] 5.1 On a clean Host with separate users and Orca, provision before placement, start a private GitHub Project Worker through the Mirror, interrupt provisioning and recover. Confirm the selected executable, authenticated MCP access, timing Events and no Forge credentials in the terminal. Submit a required wrq job from that Worker and verify the Factory accepts its Evidence for the pushed tree through merge.
- [x] 5.2 Run affected tests via `just ci test`, `just ci itest`, `just ci gate` and repeat the model checks against the final implementation. Review until no minor or higher findings remain.
