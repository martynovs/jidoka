//! Persisted typed review Findings and per-reviewer `last_reviewed_head` / `base_head` tracking.

use jidoka_domain::finding::{FindingStatus, PostMergeAction, Severity};

use crate::Error;

/// A new typed Finding to persist for a Step visit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFinding {
    /// Factory issue id (`project#number`).
    pub issue: String,
    /// Pipeline Step name.
    pub step: String,
    /// Reviewer Role name that raised the Finding.
    pub role: String,
    /// Finding categories.
    pub categories: Vec<String>,
    /// Finding severity.
    pub severity: Severity,
    /// File path and line/symbol location.
    pub location: String,
    /// Defect description.
    pub problem: String,
    /// Fix direction.
    pub fix: String,
    /// Whether this Finding blocks the Step's gate.
    pub blocking: bool,
}

/// A persisted Finding row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFinding {
    /// Unique Finding id.
    pub id: u64,
    /// Factory issue id.
    pub issue: String,
    /// Pipeline Step name.
    pub step: String,
    /// Reviewer Role name.
    pub role: String,
    /// Finding categories.
    pub categories: Vec<String>,
    /// Finding severity.
    pub severity: Severity,
    /// File path and line/symbol location.
    pub location: String,
    /// Defect description.
    pub problem: String,
    /// Fix direction.
    pub fix: String,
    /// Whether this Finding blocks the Step's gate.
    pub blocking: bool,
    /// Current lifecycle status.
    pub status: FindingStatus,
    /// Number of times this Finding was bounced/disputed as still present.
    pub bounce_count: u32,
}

/// Persisted `last_reviewed_head` (and `base_head` on rebase) for incremental review deltas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewHead {
    /// Commit SHA reviewed on the most recent reviewer visit.
    pub last_reviewed_head: String,
    /// Base commit SHA at the time of that review (used for `git range-diff` after rebase).
    pub base_head: Option<String>,
}

/// The pushed head accepted at one Course visit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedHead {
    /// Commit SHA confirmed on the Forge.
    pub sha: String,
    /// Tree content hash at that commit.
    pub tree: String,
    /// Accepted Evidence references.
    pub evidence: Vec<String>,
}

/// Atomic Findings, review-head, post-merge action, and dispute-escalation changes committed
/// inside [`Findings::advance_with_findings`] in the same transaction as the Course update.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FindingsCommit {
    /// Updates to existing open Findings `(id, next_status, next_bounce_count)`.
    pub updates: Vec<(u64, FindingStatus, u32)>,
    /// Newly reported Findings to insert.
    pub new_findings: Vec<NewFinding>,
    /// When `Some(step)`, close all open non-blocking Findings for `(issue, step)` as `ClosedByApproval`.
    pub close_non_blocking_step: Option<String>,
    /// Optional `(role, last_reviewed_head, base_head)` to upsert into `review_heads`.
    pub review_head: Option<(String, String, Option<String>)>,
    /// Pushed head accepted at the Course visit being marked done.
    pub accepted_head: Option<AcceptedHead>,
    /// Declared post-merge human-only actions to persist for `issue`.
    pub post_merge_actions: Vec<PostMergeAction>,
    /// Coordinator Decision request messages `(project, body)` for Findings crossing `dispute_limit`.
    pub dispute_escalations: Vec<(String, String)>,
}

/// Storage port for typed Findings and incremental reviewer head tracking.
pub trait Findings: Send + Sync {
    /// Persist a new Finding and return its id.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_finding(&self, finding: &NewFinding, at: i64) -> Result<u64, Error>;

    /// List open Findings for `issue`, optionally filtered to those raised by `role`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn open_findings(&self, issue: &str, role: Option<&str>) -> Result<Vec<StoredFinding>, Error>;

    /// Update a Finding's status and bounce count; returns whether a row was updated.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn update_finding(
        &self,
        id: u64,
        status: FindingStatus,
        bounce_count: u32,
        at: i64,
    ) -> Result<bool, Error>;

    /// Close all open non-blocking Findings for `(issue, step)` as `ClosedByApproval`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn close_non_blocking(&self, issue: &str, step: &str, at: i64) -> Result<usize, Error>;

    /// Record or update the `last_reviewed_head` (and optional `base_head`) for `(issue, role)`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_review_head(
        &self,
        issue: &str,
        role: &str,
        head: &str,
        base_head: Option<&str>,
        at: i64,
    ) -> Result<(), Error>;

    /// Read the persisted `ReviewHead` for `(issue, role)`, if any.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn review_head(&self, issue: &str, role: &str) -> Result<Option<ReviewHead>, Error>;

    /// The head accepted at `visit` (the first Course visit is 1).
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn accepted_head(&self, _issue: &str, _visit: usize) -> Result<Option<AcceptedHead>, Error> {
        Ok(None)
    }

    /// Persist declared post-merge human-only actions for `issue`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_post_merge_actions(
        &self,
        issue: &str,
        actions: &[PostMergeAction],
        at: i64,
    ) -> Result<(), Error>;

    /// List declared post-merge human-only actions for `issue` in insertion order.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn post_merge_actions(&self, issue: &str) -> Result<Vec<PostMergeAction>, Error>;

    /// Consume the next stored Event or retry a deferred done or exit, committing its Course [`Advance`](crate::Advance)
    /// and [`FindingsCommit`] in the same transaction. An Advance with no visits requires no
    /// existing Course; otherwise its last visit must finish the Step and visit the Course still
    /// stands at. A done must come from the Outpost of a current Worker on the issue. Return
    /// false for an Event neither next nor deferred, stale Course or Worker, or a done from the wrong Outpost;
    /// only a next Event moves the cursor. With a `placement`, bind the next Worker on
    /// the selected Outpost, respecting any Host the Strategy requires.
    /// Sequence zero applies an administrative change without consuming an Event.
    ///
    /// # Errors
    /// [`Error::NoHost`] if there are Hosts and none can take the next Worker; the Event stays pending.
    /// [`Error::Refused`] or [`Error::Storage`] when the transaction cannot commit.
    fn advance_with_findings(
        &self,
        outpost: &str,
        upto: u64,
        change: Option<&crate::Advance>,
        findings: Option<&FindingsCommit>,
        placement: Option<crate::OutpostPlacement<'_>>,
        at: i64,
    ) -> Result<bool, Error>;
}
