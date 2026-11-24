//! What the Outpost keeps sealed: the key it is known by on the link. The store keeps a secret sealed and never reads it; what seals and
//! opens it is `jidoka_secrets::Vault`.

use jidoka_secrets::Sealed;

use crate::Error;

/// The secrets of an Outpost, by name.
pub trait Secrets: Send + Sync {
    /// A secret, sealed, by its name; `None` when there is none.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error>;

    /// Keep a secret under a name that has none: whether it was kept. A secret that is there is left as it is.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn keep_secret(&self, name: &str, sealed: &Sealed) -> Result<bool, Error>;
}
