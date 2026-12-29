//! Durable state for the Factory-owned merge Step.

use jidoka_auth::UserId;
use serde::{Deserialize, Serialize};

use crate::{Advance, Error, ForgeIntent, Inbox, MessageId, Replied, WorkerId};

/// The exact observed content of one Forge comment, without copying its body into the decision key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ForgeInputComment {
    /// Immutable comment number within its Forge source.
    pub id: u64,
    /// Fingerprint of the observed comment body.
    pub revision: String,
}

/// The Factory's persisted merge request and decision for an issue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeProgress {
    /// Revision returned by the store, zero before the first save.
    pub version: u64,
    /// Forge merge request number once opened or adopted.
    pub number: Option<u64>,
    /// The unresolved Intent for the request, if any.
    pub intent: Option<String>,
    /// Whether Forge acknowledged a synchronous expected-head merge for the active Intent.
    /// Clear this when retiring or replacing that Intent; Forge must still confirm the target branch.
    pub receipt: bool,
    /// Latest published branch head observed for a completed legacy Course without an Intent.
    /// Keep it if the branch disappears so that absence does not erase possible unlanded work.
    pub legacy_head: Option<String>,
    /// Why the merge must wait, if it cannot proceed.
    pub wait: Option<String>,
    /// When the current Wait began, set by the store.
    pub wait_since: Option<i64>,
    /// Whether merge reconciliation and completion work are finished.
    pub finalized: bool,
    /// The Coordinator's active check or return Decision, independent of the current Wait.
    pub decision: Option<MergeDecisionRequest>,
    /// Authorization to retry the Forge merge on the same head after a conflict.
    /// Other gate Decisions do not replace this request.
    pub conflict: Option<MergeDecisionRequest>,
    /// Reasons that already returned this Course, grouped by the candidate head.
    pub returns: Vec<MergeReturn>,
    /// When this candidate began waiting for checks, even if a later read fails.
    pub check_wait: Option<MergeCheckWait>,
}

/// The exact candidate and decision the Coordinator was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeDecisionRequest {
    /// Decision request in the Coordinator's Inbox.
    pub message: MessageId,
    /// Candidate commit SHA.
    pub head: String,
    /// Gate that needs this decision.
    pub purpose: MergeDecisionPurpose,
}

/// What a merge Decision request asks the Coordinator to reconsider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeDecisionPurpose {
    /// Recheck required checks after a timeout.
    ChecksTimeout,
    /// Reconsider a Forge merge conflict.
    Conflict,
    /// Return the candidate for the named gates after reaching the automatic return limit.
    Return(Vec<String>),
    /// Revisit the owning Step for this open blocking Finding.
    FindingReturn(u64),
}

/// A Decision request to create with the merge progress.
#[derive(Debug)]
pub struct NewMergeRequest<'a> {
    /// Message shown to the Coordinator.
    pub body: &'a str,
    /// Candidate commit SHA.
    pub head: &'a str,
    /// Gate that needs this decision.
    pub purpose: &'a MergeDecisionPurpose,
}

/// A recorded merge return for a candidate head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeReturn {
    /// Candidate commit SHA.
    pub head: String,
    /// Reasons for the recorded return.
    pub reasons: Vec<String>,
    /// The blocking Finding that required this return, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding: Option<u64>,
}

/// The start of the required Forge check wait for a candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergeCheckWait {
    /// Candidate commit SHA.
    pub head: String,
    /// Milliseconds since the epoch.
    pub since: i64,
}

/// The selected placement for the next Worker when a merge returns a Course.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeWorkerBinding {
    /// The Worker in [`Advance::next`].
    pub worker: WorkerId,
    /// Its selected Outpost.
    pub outpost: String,
    /// Its selected Host, or none if the Outpost has not registered any Hosts.
    pub host: Option<String>,
    /// The required kind of Agent on the selected Host.
    pub kind: jidoka_domain::agent::AgentKind,
    /// How long a fault on the selected Host may last before this Role cannot be placed.
    pub fast_after: i64,
}

/// Other changes to commit in the same transaction as merge progress.
#[derive(Debug, Default)]
pub struct MergeEffect<'a> {
    /// Record a new Intent before attempting the write on the Forge.
    pub record: Option<&'a ForgeIntent>,
    /// Mark this Intent successful.
    pub complete: Option<&'a str>,
    /// Remove this unfulfilled Intent from pending while retaining its audit record.
    pub retire: Option<&'a str>,
    /// Retire merge Handoffs for this issue and these exact subjects without replying.
    pub retire_handoffs: &'a [&'a str],
    /// Advance the Course after confirmation or return it for more work.
    pub advance: Option<&'a Advance>,
    /// Bind the next Worker in the same transaction that creates its Command.
    pub binding: Option<&'a MergeWorkerBinding>,
    /// Send a Decision request. Conflict requests update only the dispatch retry slot.
    pub request: Option<&'a NewMergeRequest<'a>>,
    /// Deliver the return reason and what to do to the next Worker's Inbox.
    pub worker_note: Option<&'a str>,
}

/// Exclusive ownership of this issue's merge reconciliation until the guard is dropped.
pub trait MergeLock {
    /// Check that the lock's connection still holds exclusive ownership before a Forge write.
    fn check(&self) -> Result<(), Error>;
}

/// A User or authenticated Manager explicitly deciding a Guarded-path Handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardedActor {
    /// A signed-in User.
    User(UserId),
    /// A Manager acting within an issued authorization.
    Manager {
        /// The User who approved the authorization.
        user: UserId,
        /// The registered Outpost the authorization is tied to.
        outpost: String,
        /// The Manager request for which the authorization was issued.
        authorization_id: String,
    },
}

/// A Guarded-path Handoff bound to one merge request, candidate head, and matched paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedHandoff {
    /// Project that owns the merge request.
    pub project: String,
    /// Issue whose Course is waiting.
    pub issue: String,
    /// Forge merge request number.
    pub number: u64,
    /// Candidate commit SHA.
    pub head: String,
    /// Matched Guarded paths, absent on historical Handoffs without that binding.
    pub paths: Option<Vec<String>>,
    /// Handoff in the Project's human Inbox.
    pub message: MessageId,
    /// Whether this Handoff still authorizes the head and matched path set.
    pub approved: bool,
}

/// Storage port for Factory-owned merges and their Forge inputs.
pub trait Merges: Send + Sync {
    /// Claim this issue for reconciliation across Pollers, or return `None` if already claimed.
    /// Dropping the guard initiates release; it must not keep a storage transaction open.
    fn try_lock_merge(&self, issue: &str) -> Result<Option<Box<dyn MergeLock + '_>>, Error>;

    /// Read merge progress, returning the default before the first save.
    fn merge_progress(&self, issue: &str) -> Result<MergeProgress, Error>;

    /// List issues in `project` with unfinished merge progress, or active Courses
    /// with open Forge Inputs and no merge progress, ordered by issue.
    fn unfinished_merges(&self, project: &str) -> Result<Vec<String>, Error>;

    /// List the issue and reason for each current merge Wait in `project`, ordered by issue.
    fn merge_waits(&self, project: &str) -> Result<Vec<(String, String)>, Error>;

    /// Commit progress, any Event and `effect` only if `next.version` matches the current revision.
    /// A successful save increments the revision; `false` means the revision or selected placement
    /// is no longer current and nothing was written.
    fn save_merge(
        &self,
        issue: &str,
        next: &MergeProgress,
        effect: MergeEffect<'_>,
        at: i64,
    ) -> Result<bool, Error>;

    /// Send a required-check Handoff once per observed approval wait for this check and head.
    fn ensure_check_handoff(
        &self,
        project: &str,
        number: u64,
        head: &str,
        check: &str,
        body: &str,
        at: i64,
    ) -> Result<(), Error>;

    /// Close and unlink obsolete required-check Handoffs for this merge request.
    /// No head retires all; a head retains only that head, further limited by `awaiting` when known.
    fn retire_check_handoffs(
        &self,
        project: &str,
        number: u64,
        head: Option<&str>,
        awaiting: Option<&[String]>,
        at: i64,
    ) -> Result<(), Error>;

    /// Send a merge Handoff once for this `(issue, subject)` until explicitly retired.
    fn ensure_merge_handoff(
        &self,
        issue: &str,
        subject: &str,
        body: &str,
        at: i64,
    ) -> Result<(), Error>;

    /// Whether a merge Handoff has been issued for this subject and not explicitly retired.
    fn has_merge_handoff(&self, issue: &str, subject: &str) -> Result<bool, Error>;

    /// Reuse the latest Handoff for this `(project, number, head)` only if its matched path set is unchanged.
    fn ensure_guarded_handoff(
        &self,
        project: &str,
        issue: &str,
        number: u64,
        head: &str,
        paths: &[String],
        body: &str,
        at: i64,
    ) -> Result<GuardedHandoff, Error>;

    /// Supersede the Handoff for this head when no changed paths are still Guarded.
    fn clear_guarded_handoff(
        &self,
        project: &str,
        number: u64,
        head: &str,
        at: i64,
    ) -> Result<(), Error>;

    /// Supersede Handoffs for every head except the current one, or for all heads if the request closed.
    fn retire_guarded_heads(
        &self,
        project: &str,
        number: u64,
        current_head: Option<&str>,
        at: i64,
    ) -> Result<(), Error>;

    /// Read the binding of this Message, if it is a Guarded-path Handoff.
    fn guarded_handoff(&self, message: MessageId) -> Result<Option<GuardedHandoff>, Error>;

    /// Commit an explicit decision for the observed head with current Access and the Manager audit.
    fn decide_guarded_handoff_as(
        &self,
        message: MessageId,
        expected_head: &str,
        actor: &GuardedActor,
        approve: bool,
        at: i64,
    ) -> Result<Replied, Error>;

    /// Read the issue's withdrawal epoch, or 0 before its first withdrawal.
    /// Capture it before fetching the Forge snapshot used to deliver, retire or resolve Inputs.
    fn forge_input_epoch(&self, issue: &str) -> Result<u64, Error>;

    /// Deliver this revision of a Forge comment to an Agent Role and each projected Inbox.
    /// A human copy binds the decision to this revision and the observed `earlier` revisions.
    /// Empty `inboxes` retire superseded copies without sending anything.
    /// Returns whether any new Inbox copy was delivered.
    fn deliver_forge_input(
        &self,
        project: &str,
        issue: &str,
        source: &str,
        comment: &ForgeInputComment,
        earlier: &[ForgeInputComment],
        inboxes: &[Inbox],
        body: &str,
        at: i64,
        epoch: u64,
    ) -> Result<bool, Error>;

    /// Whether a User or Manager explicitly resolved this revision, alone or with a later comment.
    fn forge_input_resolved(
        &self,
        issue: &str,
        source: &str,
        comment: &ForgeInputComment,
    ) -> Result<bool, Error>;

    /// Close copies no longer present in a complete snapshot of one Forge Input scope.
    fn retire_missing_forge_inputs(
        &self,
        project: &str,
        issue: &str,
        prefix: &str,
        present: &std::collections::BTreeMap<String, std::collections::BTreeSet<u64>>,
        at: i64,
        epoch: u64,
    ) -> Result<(), Error>;

    /// Close and redact every Inbox copy linked to an issue known to be confidential.
    /// Advance the epoch even if there are no copies, so only a new public observation can deliver again.
    fn withdraw_forge_inputs(&self, project: &str, issue: &str, at: i64) -> Result<(), Error>;

    /// Close Inbox copies covered by verified Forge resolution without recording a Factory decision.
    fn resolve_native_forge_input(
        &self,
        project: &str,
        issue: &str,
        source: &str,
        comments: &[u64],
        at: i64,
        epoch: u64,
    ) -> Result<(), Error>;

    /// Resolve the comment shown in a human Inbox and the earlier comments it covered.
    fn resolve_forge_input(
        &self,
        message: MessageId,
        actor: &GuardedActor,
        at: i64,
    ) -> Result<(), Error>;
}
