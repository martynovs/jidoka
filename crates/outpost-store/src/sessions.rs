use crate::{Error, WorkerId};

/// Metadata for a collected Agent Session stored on the Outpost
/// ([ADR 0020](../../../docs/adr/0020-the-outpost-collects-each-session-from-the-agents-own-files.md)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    /// Worker identifier the Session belongs to.
    pub worker: WorkerId,
    /// Factory issue id (`project#number`).
    pub issue: String,
    /// Role name.
    pub role: String,
    /// Host path of the Session file being tailed.
    pub source_path: String,
    /// Byte offset read so far in `source_path`.
    pub byte_offset: u64,
    /// Last update timestamp in milliseconds since Unix epoch.
    pub updated_at: i64,
}

/// Persistent storage of full Agent Session files on the Outpost.
pub trait Sessions: Send + Sync {
    /// Append a newly tailed JSONL `content` chunk for `worker` and advance its `byte_offset`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn append_session_chunk(
        &self,
        worker: &WorkerId,
        issue: &str,
        role: &str,
        source_path: &str,
        byte_offset: u64,
        content: &str,
        at: i64,
    ) -> Result<(), Error>;

    /// Return the persisted byte offset for `(worker, source_path)`, or `0` if not yet recorded.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn session_offset(&self, worker: &WorkerId, source_path: &str) -> Result<u64, Error>;

    /// List all collected Sessions ordered by `updated_at` ascending, then `worker`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn list_sessions(&self) -> Result<Vec<SessionRecord>, Error>;

    /// Return the concatenated full Session JSONL content for `worker` in chunk order.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn session_content(&self, worker: &WorkerId) -> Result<String, Error>;
}
