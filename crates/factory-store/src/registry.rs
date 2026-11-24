//! What the Factory is told to track and the secrets it holds for it: the Projects, each with the token it works on its repository with
//! ([ADR 0010](../../../docs/adr/0010-secrets-are-envelope-encrypted.md)). The store keeps a secret sealed and never reads it; what seals and
//! opens it is `jidoka_secrets::Vault`.

use jidoka_secrets::Sealed;

use crate::Error;

/// A Project the Factory tracks, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    /// The Factory's id of the Project.
    pub id: String,
    /// The kind of Forge: `forgejo`, `gitea`, `github` or `gitlab`.
    pub forge: String,
    /// The address of the Forge's API, without a slash at its end.
    pub url: String,
    /// The repository, `owner/name` (on GitLab the group path may have slashes).
    pub repo: String,
    /// Whether the Factory closes an issue on the Forge when its Pipeline completes.
    pub close_on_completion: bool,
    /// The last four characters of its token, which is all that is ever shown of it; none when it has no token or the token is too short.
    /// Read from the store, and not written.
    pub token_last_four: String,
}

/// The name of the secret that is the token of a Project: the context it is sealed for.
#[must_use]
pub fn project_token(id: &str) -> String {
    format!("project/{id}/token")
}

/// The Projects and the secrets.
pub trait Registry: Send + Sync {
    /// The Projects, by id.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn projects(&self) -> Result<Vec<ProjectRow>, Error>;

    /// Make a Project tracked as `project` says, replacing what it was; with a `token`, that is its token from now on, and without one the
    /// token it had is kept. The two are written together.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails, or when another Project has the repository.
    fn set_project(&self, project: &ProjectRow, token: Option<&Sealed>) -> Result<(), Error>;

    /// Stop tracking a Project, and forget its token. Whether there was one.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn remove_project(&self, id: &str) -> Result<bool, Error>;

    /// A secret, sealed, by its name; `None` when there is none.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error>;

    /// Seal again every secret that is not sealed under the key-encryption key `current`, as `rewrap` says, all together. How many.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or `rewrap` does: nothing is changed then.
    fn rewrap_secrets(
        &self,
        current: &str,
        rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, jidoka_secrets::Error>,
    ) -> Result<usize, Error>;
}
