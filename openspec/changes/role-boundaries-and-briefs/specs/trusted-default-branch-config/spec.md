# Spec: Trusted Default-Branch Config

## Purpose

Prevent an unmerged issue branch from altering its own Pipeline, Briefs, Strategies, skills, or teardown cleanup commands before human approval of the Guarded-path Handoff.

## ADDED Requirements

### Requirement: All .jidoka/ configuration is read from the default branch
The Factory (from the Forge) and the Outpost (from its Mirror) SHALL read all `.jidoka/` configuration — including Guarded paths, required `wrq` jobs, Pipelines, Strategies, Brief sections, skills, and teardown cleanup commands — exclusively from the repository's default branch, never from an issue's Worktree. Changes to `.jidoka/` on an issue branch SHALL take effect only after a person or their Manager approves the Guarded-path Handoff and merges the branch.

#### Scenario: Unmerged .jidoka/ edit on issue branch does not affect its own review or teardown
- **WHEN** an issue branch modifies `.jidoka/briefs/reviewer.md` or `.jidoka/` cleanup commands
- **THEN** the review Step and Worker teardown still use the default branch's `.jidoka/` files until the merge request is approved and merged
