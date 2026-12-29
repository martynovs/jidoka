//! Pure CI mode, Repair mode, and merge-gate rules ([work](../../../docs/work.md#moving-a-pipeline-forward)).

use std::collections::{BTreeMap, BTreeSet};

/// A Project's choice of where CI must pass before an issue's merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiMode {
    /// The Forge's required checks must pass on the head before the merge.
    Forge,
    /// Evidence is the only gate before merge; the Forge's checks run on the default branch after merge.
    Main,
}

impl CiMode {
    /// Storage/config name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Forge => "forge",
            Self::Main => "main",
        }
    }

    /// Parse a CI mode name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "forge" => Some(Self::Forge),
            "main" => Some(Self::Main),
            _ => None,
        }
    }
}

/// In CI mode `main`, what follows a check that fails on the default branch after a merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairMode {
    /// Open a separate repair issue while other merges go on.
    Issue,
    /// Keep working on the same issue while other merges wait.
    Block,
    /// No separate issue; subsequent issues rebase onto the default branch and fix it themselves.
    Rebase,
}

impl RepairMode {
    /// Storage/config name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::Block => "block",
            Self::Rebase => "rebase",
        }
    }

    /// Parse a Repair mode name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "issue" => Some(Self::Issue),
            "block" => Some(Self::Block),
            "rebase" => Some(Self::Rebase),
            _ => None,
        }
    }
}

/// Merge method supported by a Forge repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MergeMethod {
    /// Standard merge commit.
    Merge,
    /// Squash and merge commit.
    Squash,
    /// Rebase commits onto base branch (unsigned).
    Rebase,
    /// Fast-forward merge (unsigned).
    FastForward,
}

impl MergeMethod {
    /// Storage/config name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
            Self::FastForward => "fast-forward",
        }
    }

    /// Parse a merge method name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "merge" => Some(Self::Merge),
            "squash" => Some(Self::Squash),
            "rebase" => Some(Self::Rebase),
            "fast-forward" => Some(Self::FastForward),
            _ => None,
        }
    }

    /// Whether the Forge signs the resulting commit (Agents sign nothing; ADR 0016).
    #[must_use]
    pub const fn forge_signed(self) -> bool {
        matches!(self, Self::Merge | Self::Squash)
    }
}

/// Outcome of one Forge check run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckConclusion {
    /// Passed.
    Pass,
    /// Failed.
    Fail,
    /// Still queued or in progress.
    Pending,
    /// Outside-contributor CI awaiting maintainer approval (`ACTION_REQUIRED`).
    ActionRequired,
    /// A check needs Forge approval and its namesake commit status already failed.
    ActionRequiredWithFailure,
    /// Neutral conclusion (not a pass).
    Neutral,
    /// Skipped conclusion (not a pass).
    Skipped,
}

/// One CI check run reported by a Forge for a commit SHA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRun {
    /// Check name.
    pub name: String,
    /// Conclusion of this run.
    pub conclusion: CheckConclusion,
    /// Epoch milliseconds when this run completed or was updated (used to pick the newest run per check name).
    pub completed_at_ms: i64,
}

/// Repository and default-branch protection rules read from a Forge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRules {
    /// Default branch name (for example `"main"`).
    pub default_branch: String,
    /// Merge methods the repository allows.
    pub allowed_merge_methods: Vec<MergeMethod>,
    /// Required status check names on the default branch.
    pub required_checks: Vec<String>,
    /// Whether the branch must be up to date with the default branch before merging.
    pub require_up_to_date: bool,
    /// Whether the default branch requires signed commits.
    pub require_signed_commits: bool,
}

/// Project-selected merge configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConfig {
    /// Chosen CI mode.
    pub ci_mode: CiMode,
    /// Chosen Repair mode (mandatory in `CiMode::Main`).
    pub repair_mode: Option<RepairMode>,
    /// Chosen merge method (mandatory; Factory never picks one on its own).
    pub merge_method: Option<MergeMethod>,
}

/// Current state evaluated by [`evaluate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeInput<'a> {
    /// Project's merge configuration.
    pub config: &'a MergeConfig,
    /// Repository rules read from the Forge.
    pub rules: &'a RepoRules,
    /// Check runs reported for the merge request's head SHA.
    pub checks: &'a [CheckRun],
    /// Whether the branch is up to date with the default branch.
    pub up_to_date: bool,
    /// Number of open Input threads on the issue/merge request.
    pub open_inputs: usize,
}

/// What the Factory must do for an issue at the merge Step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeDecision {
    /// Proceed to merge using `method`.
    Ready {
        /// The validated merge method.
        method: MergeMethod,
    },
    /// Wait for required checks to finish (`pending` names).
    WaitForChecks {
        /// Required checks still pending, neutral, skipped, or missing.
        pending: Vec<String>,
    },
    /// Wait for open Input threads from Users with write Access to be resolved.
    WaitForInputs {
        /// Count of open Input threads.
        count: usize,
    },
    /// One or more checks are `ACTION_REQUIRED`: wait and send a Handoff to the human Inbox.
    AwaitingApproval {
        /// Check names awaiting maintainer approval.
        checks: Vec<String>,
    },
    /// One or more changed files match Guarded paths and need head-bound human Inbox approval.
    GuardedPathsApproval {
        /// Matched Guarded relative file paths.
        paths: Vec<String>,
    },
    /// Send the issue back to development (failed checks or stale branch).
    ReturnToDevelopment {
        /// Why it must return (failed check names or stale-branch reason).
        reasons: Vec<String>,
    },
    /// Wait on a mandatory human selection Handoff (merge method or Repair mode).
    Handoff {
        /// Explanation naming the choices for the human Inbox.
        message: String,
    },
    /// The Forge's branch/repo rules do not fit the Project's settings (a Failure).
    RulesMismatch {
        /// Why the Forge rules conflict with the Project's settings.
        reason: String,
    },
}

/// What the Forge can establish about a recorded merge request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeObservation<'a> {
    /// Still open at this head.
    Open(&'a str),
    /// Merged, with the source head if the Forge can establish it.
    Merged(Option<&'a str>),
    /// Closed without merging.
    Closed,
}

/// What reconciliation allows for an unresolved merge Intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeReconciliation {
    /// Re-evaluate the gates before retrying the same Intent.
    Retry,
    /// The request is open on another head; retire the Intent.
    Superseded,
    /// The Forge confirms the matching merge.
    Confirmed,
    /// A reported merge cannot be tied to the expected head.
    Unconfirmed,
    /// The request closed without merging; stop for a decision.
    Closed,
}

/// Reconcile an unresolved Intent without inferring the source of a merge from the current branch.
#[must_use]
pub fn reconcile_merge(expected: &str, observed: MergeObservation<'_>) -> MergeReconciliation {
    match observed {
        MergeObservation::Open(head) if head == expected => MergeReconciliation::Retry,
        MergeObservation::Open(_) => MergeReconciliation::Superseded,
        MergeObservation::Merged(Some(head)) if head == expected => MergeReconciliation::Confirmed,
        MergeObservation::Merged(_) => MergeReconciliation::Unconfirmed,
        MergeObservation::Closed => MergeReconciliation::Closed,
    }
}

/// Action to take in `CiMode::Main` when checks fail on the default branch after a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairAction {
    /// Open a separate repair issue while other merges continue.
    OpenRepairIssue {
        /// Failed check names on the default branch.
        failed_checks: Vec<String>,
    },
    /// Block further merges and return the merged issue for repair.
    BlockMerges {
        /// Failed check names on the default branch.
        failed_checks: Vec<String>,
    },
    /// Do not open an issue; subsequent issues rebase and fix the default branch.
    RebaseNextIssues,
}

/// Judge only the newest run per check name (deduplicating reruns).
#[must_use]
pub fn newest_runs(checks: &[CheckRun]) -> BTreeMap<&str, &CheckRun> {
    let mut newest: BTreeMap<&str, &CheckRun> = BTreeMap::new();
    for run in checks {
        newest
            .entry(run.name.as_str())
            .and_modify(|cur| {
                if run.completed_at_ms >= cur.completed_at_ms {
                    *cur = run;
                }
            })
            .or_insert(run);
    }
    newest
}

/// Reason returned by [`evaluate`] when a branch is behind the default branch and must be rebased.
pub const STALE_BRANCH_REASON: &str = "branch is behind the default branch and must be rebased";

/// Evaluate the merge gate including Guarded-path enforcement before `Ready`.
#[must_use]
pub fn evaluate_with_guarded(
    input: &MergeInput<'_>,
    changed_files: &[String],
    extra_guarded_patterns: &[String],
    guarded_approved: bool,
) -> MergeDecision {
    let decision = evaluate(input);
    if matches!(decision, MergeDecision::Ready { .. }) && !guarded_approved {
        let paths = crate::guarded::matched_guarded_paths(changed_files, extra_guarded_patterns);
        if !paths.is_empty() {
            return MergeDecision::GuardedPathsApproval { paths };
        }
    }
    decision
}

/// Evaluate whether an issue at the merge Step may merge, must wait, must return to development, needs a Handoff, or has a rules Failure.
#[must_use]
pub fn evaluate(input: &MergeInput<'_>) -> MergeDecision {
    match MergePolicy::validate(input.config, input.rules)
        .and_then(|policy| policy.check(input.checks))
    {
        Ok(checked) => checked.evaluate(input.up_to_date, input.open_inputs),
        Err(decision) => decision,
    }
}

/// Project settings verified against the Forge's repository rules, before observing a candidate.
pub struct MergePolicy<'a> {
    ci_mode: CiMode,
    method: MergeMethod,
    rules: &'a RepoRules,
}

impl<'a> MergePolicy<'a> {
    /// Verify the selected merge method, CI mode, and Repair mode.
    ///
    /// # Errors
    /// The decision to report when the Project settings and Forge rules do not permit merging.
    pub fn validate(config: &MergeConfig, rules: &'a RepoRules) -> Result<Self, MergeDecision> {
        let mut eligible = rules
            .allowed_merge_methods
            .iter()
            .copied()
            .filter(|m| !rules.require_signed_commits || m.forge_signed());
        let Some(first) = eligible.next() else {
            return Err(MergeDecision::RulesMismatch {
                reason: "repository allows no merge method compatible with its signed-commit rule"
                    .to_owned(),
            });
        };
        let Some(method) = config.merge_method else {
            let names = std::iter::once(first)
                .chain(eligible)
                .map(MergeMethod::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(MergeDecision::Handoff {
                message: format!("select a merge method for this Project ({names})"),
            });
        };
        if first != method && !eligible.any(|allowed| allowed == method) {
            return Err(MergeDecision::RulesMismatch {
                reason: format!(
                    "selected merge method `{}` is not allowed by the Forge's repository rules",
                    method.as_str()
                ),
            });
        }
        match config.ci_mode {
            CiMode::Forge if rules.required_checks.is_empty() => {
                return Err(MergeDecision::RulesMismatch {
                    reason:
                        "CI mode `forge` requires at least one required check on the default branch"
                            .to_owned(),
                });
            }
            CiMode::Main if !rules.required_checks.is_empty() => {
                return Err(MergeDecision::RulesMismatch {
                    reason: "CI mode `main` requires no required checks on the default branch"
                        .to_owned(),
                });
            }
            CiMode::Main if config.repair_mode.is_none() => {
                return Err(MergeDecision::Handoff {
                    message: "select a Repair mode for CI mode `main` (issue, block, rebase)"
                        .to_owned(),
                });
            }
            _ => {}
        }
        Ok(Self {
            ci_mode: config.ci_mode,
            rules,
            method,
        })
    }

    /// A required rebase can be acted on without check or changed-path observations.
    #[must_use]
    pub fn rebase_hold(&self, up_to_date: bool) -> Option<MergeDecision> {
        rebase_hold(self.requires_up_to_date(), Some(up_to_date))
    }

    fn requires_up_to_date(&self) -> bool {
        self.rules.require_up_to_date || self.method == MergeMethod::FastForward
    }

    /// Observe required checks before reads needed only for a candidate that may still merge.
    ///
    /// # Errors
    /// The development return for a known failed check.
    pub fn check(&self, checks: &[CheckRun]) -> Result<CheckedMerge, MergeDecision> {
        let hold = if self.ci_mode == CiMode::Forge {
            forge_check_hold(&self.rules.required_checks, checks)
        } else {
            None
        };
        let decision = hold.unwrap_or(MergeDecision::Ready {
            method: self.method,
        });
        if matches!(decision, MergeDecision::ReturnToDevelopment { .. }) {
            return Err(decision);
        }
        Ok(CheckedMerge {
            decision,
            require_up_to_date: self.requires_up_to_date(),
        })
    }
}

/// A candidate with no observed failing required check; it may still be waiting on checks.
pub struct CheckedMerge {
    decision: MergeDecision,
    require_up_to_date: bool,
}

impl CheckedMerge {
    /// Report a known check or rebase hold. The caller still needs complete changed paths
    /// and Input observations before using the returned method.
    ///
    /// # Errors
    /// The action required by the observed check or ancestry condition.
    pub fn method(self, up_to_date: Option<bool>) -> Result<MergeMethod, MergeDecision> {
        if let Some(hold) = rebase_hold(self.require_up_to_date, up_to_date) {
            return Err(hold);
        }
        match self.decision {
            MergeDecision::Ready { method } => Ok(method),
            held => Err(held),
        }
    }

    /// Judge the complete set of observations.
    #[must_use]
    pub fn evaluate(self, up_to_date: bool, open_inputs: usize) -> MergeDecision {
        match self.method(Some(up_to_date)) {
            Ok(_) if open_inputs > 0 => MergeDecision::WaitForInputs { count: open_inputs },
            Ok(method) => MergeDecision::Ready { method },
            Err(held) => held,
        }
    }
}

fn rebase_hold(required: bool, up_to_date: Option<bool>) -> Option<MergeDecision> {
    (required && up_to_date == Some(false)).then(|| MergeDecision::ReturnToDevelopment {
        reasons: vec![STALE_BRANCH_REASON.to_owned()],
    })
}

/// A required check hold independent of which merge method the Project selects.
#[must_use]
pub fn forge_check_hold(required: &[String], checks: &[CheckRun]) -> Option<MergeDecision> {
    let newest = newest_runs(checks);
    let mut failed = Vec::new();
    let mut approval = Vec::new();
    let mut pending = Vec::new();

    for name in required {
        match newest.get(name.as_str()).map(|r| r.conclusion) {
            Some(CheckConclusion::Pass) => {}
            Some(CheckConclusion::Fail | CheckConclusion::ActionRequiredWithFailure) => {
                failed.push(name.clone());
            }
            Some(CheckConclusion::ActionRequired) => approval.push(name.clone()),
            Some(
                CheckConclusion::Pending | CheckConclusion::Neutral | CheckConclusion::Skipped,
            )
            | None => pending.push(name.clone()),
        }
    }

    if !failed.is_empty() {
        return Some(MergeDecision::ReturnToDevelopment { reasons: failed });
    }
    if !approval.is_empty() {
        return Some(MergeDecision::AwaitingApproval { checks: approval });
    }
    (!pending.is_empty()).then_some(MergeDecision::WaitForChecks { pending })
}

/// Determine what follows a failed default-branch check in `CiMode::Main`.
#[must_use]
pub fn repair_action(mode: RepairMode, failed_checks: Vec<String>) -> RepairAction {
    match mode {
        RepairMode::Issue => RepairAction::OpenRepairIssue { failed_checks },
        RepairMode::Block => RepairAction::BlockMerges { failed_checks },
        RepairMode::Rebase => RepairAction::RebaseNextIssues,
    }
}

/// Deduplicates reported check failures and `ACTION_REQUIRED` check approvals by `(head_sha, check_name)`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CheckPollTracker {
    reported_failures: BTreeSet<(String, String)>,
    reported_approvals: BTreeSet<(String, String)>,
}

impl CheckPollTracker {
    /// Record failing check names for `head_sha` and return only those not previously reported
    /// for this `(head_sha, check_name)` pair.
    pub fn record_failures(&mut self, head_sha: &str, failed: &[String]) -> Vec<String> {
        failed
            .iter()
            .filter(|name| {
                self.reported_failures
                    .insert((head_sha.to_owned(), (*name).clone()))
            })
            .cloned()
            .collect()
    }

    /// Return the subset of `checks` not yet recorded as `ACTION_REQUIRED` for `head_sha`
    /// without mutating the tracker (so callers can commit to storage before recording).
    #[must_use]
    pub fn unreported_approvals(&self, head_sha: &str, checks: &[String]) -> Vec<String> {
        checks
            .iter()
            .filter(|name| {
                !self
                    .reported_approvals
                    .contains(&(head_sha.to_owned(), (*name).clone()))
            })
            .cloned()
            .collect()
    }

    /// Record `ACTION_REQUIRED` check names for `head_sha` and return only those not previously
    /// reported for this `(head_sha, check_name)` pair.
    pub fn record_approvals(&mut self, head_sha: &str, checks: &[String]) -> Vec<String> {
        checks
            .iter()
            .filter(|name| {
                self.reported_approvals
                    .insert((head_sha.to_owned(), (*name).clone()))
            })
            .cloned()
            .collect()
    }

    /// Drop entries for older head SHAs once a merge request advances to `current_head_sha`.
    pub fn prune_other_heads(&mut self, current_head_sha: &str) {
        self.reported_failures
            .retain(|(sha, _)| sha == current_head_sha);
        self.reported_approvals
            .retain(|(sha, _)| sha == current_head_sha);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(required: &[&str], signed: bool) -> RepoRules {
        RepoRules {
            default_branch: "main".to_owned(),
            allowed_merge_methods: vec![MergeMethod::Squash, MergeMethod::Rebase],
            required_checks: required.iter().map(|s| (*s).to_owned()).collect(),
            require_up_to_date: true,
            require_signed_commits: signed,
        }
    }

    #[test]
    fn check_poll_tracker_deduplicates_by_head_sha_and_check_name() {
        let mut tracker = CheckPollTracker::default();
        let failed = vec!["ci/test".to_owned(), "ci/lint".to_owned()];
        assert_eq!(tracker.record_failures("sha1", &failed), failed);
        assert_eq!(
            tracker.record_failures("sha1", &failed),
            Vec::<String>::new()
        );
        // New check name on same SHA is reported; same check on new SHA is reported.
        assert_eq!(
            tracker.record_failures("sha1", &["ci/test".to_owned(), "ci/clippy".to_owned()]),
            vec!["ci/clippy".to_owned()]
        );
        assert_eq!(
            tracker.record_failures("sha2", &["ci/test".to_owned()]),
            vec!["ci/test".to_owned()]
        );
        // ACTION_REQUIRED deduplication and head pruning.
        let approvals = ["external-ci".to_owned(), "deploy".to_owned()];
        assert_eq!(tracker.unreported_approvals("sha2", &approvals), approvals);
        assert_eq!(
            tracker.record_approvals("sha2", &["external-ci".to_owned()]),
            vec!["external-ci".to_owned()]
        );
        assert_eq!(tracker.unreported_approvals("sha2", &approvals), ["deploy"]);
        assert_eq!(tracker.unreported_approvals("sha3", &approvals), approvals);
        assert_eq!(
            tracker.record_approvals("sha2", &["external-ci".to_owned()]),
            Vec::<String>::new()
        );
        tracker.prune_other_heads("sha2");
        assert_eq!(
            tracker.record_failures("sha1", &["ci/test".to_owned()]),
            vec!["ci/test".to_owned()]
        );
    }

    #[test]
    fn mode_and_method_names_round_trip() {
        for m in [CiMode::Forge, CiMode::Main] {
            assert_eq!(CiMode::from_name(m.as_str()), Some(m));
        }
        assert_eq!(CiMode::from_name("other"), None);
        for r in [RepairMode::Issue, RepairMode::Block, RepairMode::Rebase] {
            assert_eq!(RepairMode::from_name(r.as_str()), Some(r));
        }
        assert_eq!(RepairMode::from_name("other"), None);
        for mm in [
            MergeMethod::Merge,
            MergeMethod::Squash,
            MergeMethod::Rebase,
            MergeMethod::FastForward,
        ] {
            assert_eq!(MergeMethod::from_name(mm.as_str()), Some(mm));
        }
        assert_eq!(MergeMethod::from_name("other"), None);
    }

    #[test]
    fn enforces_handoffs_signed_commits_and_ci_mode_rules() {
        let r = rules(&["ci"], true);
        let unset = MergeConfig {
            ci_mode: CiMode::Forge,
            repair_mode: None,
            merge_method: None,
        };
        assert!(matches!(
            evaluate(&MergeInput {
                config: &unset,
                rules: &r,
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::Handoff { message } if message.contains("squash") && !message.contains("rebase")
        ));

        let bad_method = MergeConfig {
            ci_mode: CiMode::Forge,
            repair_mode: None,
            merge_method: Some(MergeMethod::Rebase),
        };
        assert!(matches!(
            evaluate(&MergeInput {
                config: &bad_method,
                rules: &r,
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::RulesMismatch { .. }
        ));

        let main_no_repair = MergeConfig {
            ci_mode: CiMode::Main,
            repair_mode: None,
            merge_method: Some(MergeMethod::Squash),
        };
        let r_main = rules(&[], false);
        assert!(matches!(
            evaluate(&MergeInput {
                config: &main_no_repair,
                rules: &r_main,
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::Handoff { message } if message.contains("issue, block, rebase")
        ));

        // CI mode mismatch with required checks.
        let forge_no_checks = MergeConfig {
            ci_mode: CiMode::Forge,
            repair_mode: None,
            merge_method: Some(MergeMethod::Squash),
        };
        assert!(matches!(
            evaluate(&MergeInput {
                config: &forge_no_checks,
                rules: &r_main,
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::RulesMismatch { .. }
        ));
        assert!(matches!(
            evaluate(&MergeInput {
                config: &main_no_repair,
                rules: &r,
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::RulesMismatch { .. }
        ));
        // Signed commits with only unsigned methods allowed is a RulesMismatch.
        let unsigned_only = RepoRules {
            allowed_merge_methods: vec![MergeMethod::Rebase],
            ..r
        };
        assert!(matches!(
            evaluate(&MergeInput {
                config: &forge_no_checks,
                rules: &unsigned_only,
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::RulesMismatch { .. }
        ));
    }

    #[test]
    fn fast_forward_needs_the_base_even_if_other_methods_do_not() {
        let rules = RepoRules {
            allowed_merge_methods: vec![MergeMethod::Merge, MergeMethod::FastForward],
            require_up_to_date: false,
            ..rules(&["test"], false)
        };
        let config = MergeConfig {
            ci_mode: CiMode::Forge,
            repair_mode: None,
            merge_method: Some(MergeMethod::FastForward),
        };
        let checks = [CheckRun {
            name: "test".to_owned(),
            conclusion: CheckConclusion::Pass,
            completed_at_ms: 10,
        }];
        assert_eq!(
            evaluate(&MergeInput {
                config: &config,
                rules: &rules,
                checks: &checks,
                up_to_date: false,
                open_inputs: 0
            }),
            MergeDecision::ReturnToDevelopment {
                reasons: vec![STALE_BRANCH_REASON.to_owned()]
            }
        );
    }

    #[test]
    fn judges_newest_check_run_inputs_stale_branch_and_repair_modes() {
        let r = rules(&["lint", "test"], false);
        let cfg = MergeConfig {
            ci_mode: CiMode::Forge,
            repair_mode: None,
            merge_method: Some(MergeMethod::Squash),
        };
        let checks = vec![
            CheckRun {
                name: "lint".to_owned(),
                conclusion: CheckConclusion::Fail,
                completed_at_ms: 100,
            },
            CheckRun {
                name: "lint".to_owned(),
                conclusion: CheckConclusion::Pass,
                completed_at_ms: 200,
            },
            CheckRun {
                name: "test".to_owned(),
                conclusion: CheckConclusion::Pass,
                completed_at_ms: 200,
            },
        ];

        // Open Input thread withholds merge even when checks pass.
        assert_eq!(
            evaluate(&MergeInput {
                config: &cfg,
                rules: &r,
                checks: &checks,
                up_to_date: true,
                open_inputs: 1,
            }),
            MergeDecision::WaitForInputs { count: 1 }
        );
        // Behind default branch returns to development.
        assert!(matches!(
            evaluate(&MergeInput {
                config: &cfg,
                rules: &r,
                checks: &checks,
                up_to_date: false,
                open_inputs: 0,
            }),
            MergeDecision::ReturnToDevelopment { .. }
        ));
        // Newest run passing makes it Ready.
        assert_eq!(
            evaluate(&MergeInput {
                config: &cfg,
                rules: &r,
                checks: &checks,
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::Ready {
                method: MergeMethod::Squash
            }
        );

        // ACTION_REQUIRED awaits approval; Fail returns to dev; Neutral/Pending waits.
        assert_forge_check_outcomes(&cfg, &r);
    }

    fn assert_forge_check_outcomes(cfg: &MergeConfig, r: &RepoRules) {
        let action_req = vec![CheckRun {
            name: "lint".to_owned(),
            conclusion: CheckConclusion::ActionRequired,
            completed_at_ms: 300,
        }];
        assert_eq!(
            evaluate(&MergeInput {
                config: cfg,
                rules: r,
                checks: &action_req,
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::AwaitingApproval {
                checks: vec!["lint".to_owned()]
            }
        );
        let failed = vec![CheckRun {
            name: "lint".to_owned(),
            conclusion: CheckConclusion::Fail,
            completed_at_ms: 300,
        }];
        assert_eq!(
            evaluate(&MergeInput {
                config: cfg,
                rules: r,
                checks: &failed,
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::ReturnToDevelopment {
                reasons: vec!["lint".to_owned()]
            }
        );
        assert_eq!(
            evaluate(&MergeInput {
                config: cfg,
                rules: r,
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::WaitForChecks {
                pending: vec!["lint".to_owned(), "test".to_owned()]
            }
        );

        // CI mode main with Repair mode ready immediately + repair_action dispatch.
        let main_cfg = MergeConfig {
            ci_mode: CiMode::Main,
            repair_mode: Some(RepairMode::Issue),
            merge_method: Some(MergeMethod::Squash),
        };
        assert_eq!(
            evaluate(&MergeInput {
                config: &main_cfg,
                rules: &rules(&[], false),
                checks: &[],
                up_to_date: true,
                open_inputs: 0,
            }),
            MergeDecision::Ready {
                method: MergeMethod::Squash
            }
        );
        assert_eq!(
            repair_action(RepairMode::Issue, vec!["ci".to_owned()]),
            RepairAction::OpenRepairIssue {
                failed_checks: vec!["ci".to_owned()]
            }
        );
        assert_eq!(
            repair_action(RepairMode::Block, vec!["ci".to_owned()]),
            RepairAction::BlockMerges {
                failed_checks: vec!["ci".to_owned()]
            }
        );
        assert_eq!(
            repair_action(RepairMode::Rebase, vec!["ci".to_owned()]),
            RepairAction::RebaseNextIssues
        );
    }

    #[test]
    fn evaluate_with_guarded_covers_guarded_approved_and_clean_paths() {
        let cfg = MergeConfig {
            ci_mode: CiMode::Forge,
            repair_mode: None,
            merge_method: Some(MergeMethod::Squash),
        };
        let input = MergeInput {
            config: &cfg,
            rules: &rules(&["ci"], false),
            checks: &[CheckRun {
                name: "ci".to_owned(),
                conclusion: CheckConclusion::Pass,
                completed_at_ms: 1,
            }],
            up_to_date: true,
            open_inputs: 0,
        };
        assert_eq!(
            evaluate_with_guarded(&input, &["src/lib.rs".into()], &[], false),
            MergeDecision::Ready {
                method: MergeMethod::Squash
            }
        );
        assert_eq!(
            evaluate_with_guarded(&input, &[".jidoka/roles.toml".into()], &[], false),
            MergeDecision::GuardedPathsApproval {
                paths: vec![".jidoka/roles.toml".into()]
            }
        );
        assert_eq!(
            evaluate_with_guarded(&input, &[".jidoka/roles.toml".into()], &[], true),
            MergeDecision::Ready {
                method: MergeMethod::Squash
            }
        );
    }
}
