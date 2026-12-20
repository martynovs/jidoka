# Spec: Forge Merge Request Lifecycle and Intent Reconciliation

## Purpose

Enable the Factory to drive the full Forge merge request lifecycle across GitHub, GitLab, and Forgejo as the sole API writer, reconciling non-repeatable writes through persisted Intents with visible ids, polling authorized comments as Inputs, and gating merges on CI mode, Repair mode, branch rules, and open Input threads.

## ADDED Requirements

### Requirement: Forge port and adapters support merge requests, comments, rules, and checks
`jidoka_forge::Forge` and its GitHub, GitLab, and Forgejo adapters SHALL support opening draft or ready merge requests, finding an open merge request by head branch, reading merge request state, marking a draft ready, merging with an expected head SHA and `MergeMethod`, listing and updating comments, reading repository/branch protection rules, and listing check runs for a commit SHA.

#### Scenario: Draft merge request lifecycle succeeds across all three adapters
- **WHEN** the conformance suite opens a draft merge request, finds it by head branch, marks it ready, lists and updates its Status comment, reads repository rules and check runs, and merges with the expected head SHA
- **THEN** GitHub, GitLab, and Forgejo adapters all pass the conformance suite and return `Error::Conflict` on head SHA mismatch

### Requirement: Non-repeatable Forge writes record and reconcile Intents with visible ids
Before creating an issue, posting a comment, opening a merge request, or merging, the Factory SHALL persist an `Intent` with a `VisibleId` (`ji:XXXXXX`) in the store (SQLite and Postgres) and reconcile against current Forge state before sending. It SHALL also neutralise Forge quick actions and closing keywords in Agent-authored comment text.

#### Scenario: Retrying a comment Intent after a lost reply does not post a duplicate
- **WHEN** a `Comment` Intent with visible id `ji:A1B2C3` is executed after a prior attempt already wrote a comment containing `ji:A1B2C3` on the Forge
- **THEN** reconciliation finds `ji:A1B2C3` via `list_comments`, marks the Intent completed, and makes zero new write calls

### Requirement: Merge gating enforces CI mode, Repair mode, branch rules, and open Input threads
`jidoka_domain::merge::evaluate` SHALL require a Project-selected `MergeMethod` allowed by the Forge (rejecting unsigned rebase/fast-forward when signed commits are required), require a `RepairMode` in `CiMode::Main`, verify CI mode matches required branch checks, withhold merge while Input threads remain open, and classify `ACTION_REQUIRED` checks as awaiting human approval rather than code failure.

#### Scenario: CI mode `main` without a chosen Repair mode requests a human Handoff
- **WHEN** `evaluate` runs for a Project in `CiMode::Main` with `repair_mode = None`
- **THEN** it returns `MergeDecision::Handoff` naming the three Repair modes (`issue`, `block`, `rebase`) without merging

#### Scenario: Open Input thread withholds merge even when all checks pass
- **WHEN** all required checks pass on the expected head SHA but an Input thread from a User with write Access is still open
- **THEN** `evaluate` withholds the merge until the Input thread is resolved
