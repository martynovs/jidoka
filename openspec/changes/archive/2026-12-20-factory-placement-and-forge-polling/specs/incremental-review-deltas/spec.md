# Spec: Incremental Review Deltas

## Purpose

Avoid redundant full-diff reads on multi-round review visits by recording the last-reviewed commit SHA per reviewer visit so resumed reviewer Sessions diff incrementally in git.

## ADDED Requirements

### Requirement: Record last_reviewed_head per reviewer Step visit
When a reviewer Step visit finishes, the Factory SHALL record `last_reviewed_head` (and `base_head` if the branch was rebased). When the same reviewer Session resumes for a subsequent visit, the Factory SHALL pass that SHA so the reviewer runs `git diff <last_reviewed_head>..HEAD` or `git range-diff` directly in its Worktree. When a fresh reviewer Session starts (first visit, Host loss, or context-overflow renewal), the reviewer SHALL review the full base-to-head diff.

#### Scenario: Resumed reviewer Session receives prior head SHA
- **WHEN** a reviewer Session resumes for a second visit after developer fixes
- **THEN** the Factory supplies `last_reviewed_head` (and `base_head` on rebase) so the reviewer inspects only incremental changes in git
