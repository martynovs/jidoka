//! What the Outpost keeps sealed: the key it is known by on the link. The store keeps a secret sealed and never reads it; what seals and
//! opens it is `jidoka_secrets::Vault`.

use jidoka_secrets::{Error as SecretError, Sealed};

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

    /// Seal again every secret that is not sealed under the key-encryption key `current`, as `rewrap` says, all together. How many.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or `rewrap` does: nothing is changed then.
    fn rewrap_secrets(
        &self,
        current: &str,
        rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, SecretError>,
    ) -> Result<usize, Error>;
}
