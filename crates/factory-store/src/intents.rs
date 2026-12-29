//! Persisted Forge write Intents ([ADR 0015](../../../docs/adr/0015-forge-writes-that-cannot-repeat-are-recorded-and-reconciled-before-they-are-sent.md)).

use jidoka_domain::intent::{IntentKind, VisibleId};

use crate::Error;

/// A recorded non-repeatable Forge write Intent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeIntent {
    /// Unique identifier of this Intent.
    pub id: String,
    /// Project name this Intent belongs to.
    pub project: String,
    /// Kind of Forge write.
    pub kind: IntentKind,
    /// Where the object goes (repository name for issue, issue/MR number for comment/merge, branch for MR).
    pub target: String,
    /// Short visible id (`ji:XXXXXX`) shown in plain sight in text written to the Forge.
    pub visible_id: VisibleId,
    /// Payload text or metadata JSON for the write.
    pub body: String,
    /// Epoch milliseconds when this Intent was decided.
    pub decided_at: i64,
    /// Epoch milliseconds when this Intent was completed (or reconciled as present on the Forge).
    pub completed_at: Option<i64>,
}

/// Persistence port for Forge write Intents.
pub trait Intents: Send + Sync {
    /// Record a new pending Forge Intent before any external write.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_intent(&self, intent: &ForgeIntent) -> Result<(), Error>;

    /// Look up an Intent by its id.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn intent_by_id(&self, id: &str) -> Result<Option<ForgeIntent>, Error>;

    /// All Intents for `project` that are neither completed nor retired, ordered by `decided_at`, `id`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn pending_intents(&self, project: &str) -> Result<Vec<ForgeIntent>, Error>;

    /// Mark an Intent completed at `completed_at` unless it was retired.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn complete_intent(&self, id: &str, completed_at: i64) -> Result<(), Error>;
}
