use jidoka_auth::UserId;

use crate::Error;

/// Latest version metadata advertised by a connected Outpost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutpostVersionRow {
    /// Outpost endpoint id.
    pub outpost: String,
    /// Running `jidoka-outpost` package version.
    pub version: String,
    /// Optional git build SHA baked into the binary.
    pub build_sha: Option<String>,
    /// Timestamp (ms since Unix epoch) when this version was advertised.
    pub reported_at: i64,
}

/// Parameters for queuing a new Factory or Outpost self-update request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUpdateRequest {
    /// Unique update request identifier.
    pub id: String,
    /// `"factory"` or `"outpost"`.
    pub target_kind: String,
    /// `"factory"` or Outpost endpoint id.
    pub target_id: String,
    /// Factory admin User id who triggered the update.
    pub requested_by: UserId,
    /// Optional target version/ref requested by the admin.
    pub target_version: Option<String>,
    /// Version observed at request time, if known.
    pub from_version: Option<String>,
    /// Request timestamp in milliseconds since Unix epoch.
    pub requested_at: i64,
}

/// Persisted self-update request and its current status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRequestRow {
    /// Unique update request identifier.
    pub id: String,
    /// `"factory"` or `"outpost"`.
    pub target_kind: String,
    /// `"factory"` or Outpost endpoint id.
    pub target_id: String,
    /// Factory admin User id who triggered the update.
    pub requested_by: UserId,
    /// Request timestamp in milliseconds since Unix epoch.
    pub requested_at: i64,
    /// Optional target version/ref.
    pub target_version: Option<String>,
    /// `"pending"`, `"in_progress"`, `"completed"`, or `"failed"`.
    pub status: String,
    /// Version before the update, if known.
    pub from_version: Option<String>,
    /// Version reported after the update, if known.
    pub to_version: Option<String>,
    /// Truncated error text when `status == "failed"`.
    pub error: Option<String>,
    /// Last state transition timestamp in milliseconds since Unix epoch.
    pub updated_at: i64,
}

/// Outcome of attempting to queue a self-update request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateQueued {
    /// Queued and recorded with an `update_requested` audit Event.
    Queued(Box<UpdateRequestRow>),
    /// An update is already `pending` or `in_progress` for this target.
    AlreadyInProgress,
}

/// Persistent storage of Outpost versions and Factory/Outpost self-update requests.
pub trait Updates: Send + Sync {
    /// Record the latest version advertised by `outpost`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_outpost_version(
        &self,
        outpost: &str,
        version: &str,
        build_sha: Option<&str>,
        at: i64,
    ) -> Result<(), Error>;

    /// Return the latest advertised version for every Outpost that reported one.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn outpost_versions(&self) -> Result<Vec<OutpostVersionRow>, Error>;

    /// Atomically queue a self-update request (if none is already `pending`/`in_progress` for the
    /// same target) and record an `update_requested` audit Event.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn request_update(&self, req: &NewUpdateRequest) -> Result<UpdateQueued, Error>;

    /// Return the active (`pending` or `in_progress`) update request for `outpost`, if any.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn pending_update_for_outpost(&self, outpost: &str) -> Result<Option<UpdateRequestRow>, Error>;

    /// Return the active (`pending` or `in_progress`) update request for the Factory, if any.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn pending_update_for_factory(&self) -> Result<Option<UpdateRequestRow>, Error>;

    /// Transition an update request to `in_progress` (if it belongs to `target_kind`/`target_id`
    /// and is currently `pending`).
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn mark_update_in_progress(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        from_version: Option<&str>,
        at: i64,
    ) -> Result<bool, Error>;

    /// Transition an active update request to `completed` and record an `update_completed` Event.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn complete_update(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        to_version: Option<&str>,
        at: i64,
    ) -> Result<bool, Error>;

    /// Transition an active update request to `failed` and record an `update_failed` Event.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn fail_update(
        &self,
        id: &str,
        target_kind: &str,
        target_id: &str,
        error: &str,
        at: i64,
    ) -> Result<bool, Error>;

    /// List recent self-update requests ordered newest-first, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn list_updates(&self, limit: u32) -> Result<Vec<UpdateRequestRow>, Error>;
}
