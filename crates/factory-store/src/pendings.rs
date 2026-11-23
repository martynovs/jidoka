//! What a first request kept for a second, kept by the same store as the rest of its state: the state and nonce of a Forge sign-in, the
//! state of a passkey ceremony. The rules are those of `jidoka_auth::PendingBook`: a record is taken once, before it ends, by the request it is
//! for. No Event is written: a record is a step of a request, not a change of what the Factory holds.

use jidoka_auth::{Pending, PendingId};

use crate::Error;

/// The pending records.
pub trait Pendings: Send + Sync {
    /// A first request keeps a record under a name.
    ///
    /// # Errors
    /// [`Error::Pending`] when the name is taken, [`Error::Storage`] when the database fails.
    fn keep_pending(&self, id: &PendingId, pending: &Pending) -> Result<(), Error>;

    /// A second request takes what the first kept: its payload if the record is of this `kind` and has not ended at `at`, and the record is
    /// gone either way. A record of another kind is left for the request it is for.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn take_pending(&self, id: &PendingId, kind: &str, at: i64) -> Result<Option<String>, Error>;

    /// The records that have ended at `at` are removed. How many.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn sweep_pendings(&self, at: i64) -> Result<usize, Error>;
}
