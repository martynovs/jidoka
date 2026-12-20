use jidoka_domain::usage::{UsageRecord, WorkerMeta};

use crate::Error;

/// Persistent OpenTelemetry `worker_usage` accounting on the Factory
/// ([ADR 0014](../../../docs/adr/0014-agents-report-usage-and-telemetry-over-opentelemetry.md)).
pub trait Usage: Send + Sync {
    /// Persist one `worker_usage` Event keyed by `(outpost, seq)` (idempotent on duplicates).
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_usage(&self, outpost: &str, seq: u64, record: &UsageRecord) -> Result<(), Error>;

    /// Return all recorded Usage rows, optionally filtered by `project` and/or `issue`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn usage_records(
        &self,
        project: Option<&str>,
        issue: Option<&str>,
    ) -> Result<Vec<UsageRecord>, Error>;

    /// Return all Workers ever placed via Commands, optionally filtered by `project` and/or
    /// `issue`, so aggregation marks Workers without exported Usage as unknown rather than zero.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn placed_workers(
        &self,
        project: Option<&str>,
        issue: Option<&str>,
    ) -> Result<Vec<WorkerMeta>, Error>;
}
