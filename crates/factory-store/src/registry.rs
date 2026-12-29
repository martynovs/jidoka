//! What the Factory is told to track and the secrets it holds for it: the Projects, each with the token it works on its repository with
//! ([ADR 0010](../../../docs/adr/0010-secrets-are-envelope-encrypted.md)). The store keeps a secret sealed and never reads it; what seals and
//! opens it is `jidoka_secrets::Vault`.

use jidoka_auth::{forge_endpoint, forge_identity_endpoint};
use jidoka_secrets::Sealed;

use crate::{Admins, Error};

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

impl ProjectRow {
    /// Check that this setting preserves the repository the id was first given.
    ///
    /// # Errors
    /// [`Error::ProjectRepository`] when the Forge kind, endpoint or repository changes.
    pub fn check_repository(&self, forge: &str, url: &str, repo: &str) -> Result<(), Error> {
        if self.forge == forge
            && self.repo == repo
            && (self.url == url
                || forge_endpoint(url)
                    .is_some_and(|endpoint| forge_endpoint(&self.url).as_ref() == Some(&endpoint)))
        {
            Ok(())
        } else {
            Err(Error::ProjectRepository)
        }
    }
}

/// What the Factory is set to do, as a Factory admin says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Seconds between two polls of the Forges.
    pub poll_secs: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { poll_secs: 60 }
    }
}

/// The name of the secret that is the token of a Project: the context it is sealed for.
#[must_use]
pub fn project_token(id: &str) -> String {
    format!("project/{id}/token")
}

/// A Forge a person may sign in with, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeRow {
    /// The name the Factory gives it: the `forge` of an invitation and of an account.
    pub name: String,
    /// The kind of Forge: `github`, `gitlab`, `forgejo` or `gitea`.
    pub kind: String,
    /// Its address.
    pub url: String,
    /// The API of a GitHub that is not github.com.
    pub api: Option<String>,
    /// The id of the OAuth application registered on the Forge for the Factory.
    pub client_id: String,
    /// What the Forge says its ID tokens are issued by, when it is not its address.
    pub issuer: Option<String>,
    /// Whether the Forge takes a PKCE challenge.
    pub pkce: bool,
    /// The last four characters of the secret of the application, which is all that is ever shown of it. Read, and not written.
    pub secret_last_four: String,
}

impl ForgeRow {
    /// Check that this setting preserves the authority the name was first given.
    ///
    /// # Errors
    /// [`Error::ForgeAuthority`] when the kind or identity endpoint changes.
    pub fn check_authority(&self, kind: &str, url: &str, api: Option<&str>) -> Result<(), Error> {
        if self.kind == kind
            && forge_identity_endpoint(kind, url, api).is_some_and(|endpoint| {
                forge_identity_endpoint(&self.kind, &self.url, self.api.as_deref()).as_ref()
                    == Some(&endpoint)
            })
        {
            Ok(())
        } else {
            Err(Error::ForgeAuthority)
        }
    }
}

/// The authority bound to a Forge name independently of whether it is offered for sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeIdentity {
    /// The name stored with a User's account.
    pub name: String,
    /// The kind of Forge.
    pub kind: String,
    /// Its address.
    pub url: String,
    /// The API of a GitHub that is not github.com.
    pub api: Option<String>,
}

/// The name of the secret that is the client secret of a Forge to sign in with: the context it is sealed for.
#[must_use]
pub fn forge_secret(name: &str) -> String {
    format!("forge/{name}/client_secret")
}

/// The name of the secret that holds the Factory's `wrq` API credential: the context it is sealed for.
#[must_use]
pub const fn wrq_secret() -> &'static str {
    "wrq/token"
}

/// The Project's confirmed Forge SSH route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeSsh {
    /// Confirmed SSH endpoint for the repository.
    pub url: String,
    /// Trusted OpenSSH public host keys, without hostnames.
    pub host_keys: Vec<String>,
}

/// The confirmed route and registration status of the offered Forge key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeKeyReceipt {
    /// The Project's confirmed Forge SSH route in the transaction accepting the offer.
    pub route: ForgeSsh,
    /// Whether this exact key is registered and not being revoked.
    pub ready: bool,
}

/// The Factory's record of an Outpost's public Forge key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeKey {
    /// Project whose Forge manages the key.
    pub project: String,
    /// Outpost that holds the private key.
    pub outpost: String,
    /// Canonical OpenSSH public key, without a comment.
    pub public_key: String,
    /// Forge identifier when registration has been confirmed.
    pub forge_id: Option<u64>,
    /// Whether the key must be revoked rather than registered.
    pub revoking: bool,
}

/// The Projects and the secrets.
pub trait Registry: Send + Sync {
    /// The Projects, by id.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn projects(&self) -> Result<Vec<ProjectRow>, Error>;

    /// Track a Project and its settings; with a `token`, that is its token from now on, and without one the token it had is kept.
    /// The repository bound to its id and the settings and token are written together.
    ///
    /// # Errors
    /// [`Error::ProjectRepository`] when the id has another repository, or its existing work has no known repository;
    /// [`Error::Storage`] when the database fails, or when another Project has the repository.
    fn set_project(&self, project: &ProjectRow, token: Option<&Sealed>) -> Result<(), Error>;

    /// The confirmed Forge SSH route, if configured.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn project_ssh(&self, _project: &str) -> Result<Option<ForgeSsh>, Error> {
        Ok(None)
    }

    /// The confirmed Forge SSH route only if the Outpost is currently routed to the Project.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn project_ssh_for_outpost(
        &self,
        _project: &str,
        _outpost: &str,
        _admins: &Admins,
    ) -> Result<Option<ForgeSsh>, Error> {
        Ok(None)
    }

    /// Save the Project, token and SSH route together. No route clears it and retires the Project's keys.
    ///
    /// # Errors
    /// As for [`Self::set_project`], or [`Error::Storage`] when SSH routes are not supported.
    fn set_project_with_ssh(
        &self,
        _project: &ProjectRow,
        _token: Option<&Sealed>,
        _ssh: Option<&ForgeSsh>,
    ) -> Result<(), Error> {
        Err(Error::Storage(
            "Forge SSH routes are not supported".to_owned(),
        ))
    }

    /// The Project's Forge keys, including keys awaiting revocation.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn forge_keys(&self, _project: &str) -> Result<Vec<ForgeKey>, Error> {
        Ok(Vec::new())
    }

    /// Accept an offer only with a confirmed route and current Access, and never for a key being
    /// revoked or held by another Project or Outpost. A new key retires the previous keys for that
    /// Outpost and Project. Return the route and whether the offered key is registered in the same
    /// transaction.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn offer_forge_key(
        &self,
        _project: &str,
        _outpost: &str,
        _public_key: &str,
        _admins: &Admins,
    ) -> Result<Option<ForgeKeyReceipt>, Error> {
        Ok(None)
    }

    /// Record the Forge id of a key that still exists, even if it is being revoked.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or Forge keys are not supported.
    fn record_forge_key(&self, _key: &ForgeKey, _forge_id: u64) -> Result<(), Error> {
        Err(Error::Storage("Forge keys are not supported".to_owned()))
    }

    /// Retire the exact key, without undoing a prior retirement.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or Forge keys are not supported.
    fn retire_forge_key(&self, _key: &ForgeKey) -> Result<(), Error> {
        Err(Error::Storage("Forge keys are not supported".to_owned()))
    }

    /// Forget a retiring key after confirming its removal from the Forge.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or Forge keys are not supported.
    fn forget_forge_key(&self, _key: &ForgeKey) -> Result<(), Error> {
        Err(Error::Storage("Forge keys are not supported".to_owned()))
    }

    /// Stop tracking a Project, and forget its token and SSH route. The id remains bound to its repository. Whether it was tracked.
    ///
    /// # Errors
    /// [`Error::ProjectForgeKeys`] while the Project has Forge key entries; [`Error::Storage`] when the database fails.
    fn remove_project(&self, id: &str) -> Result<bool, Error>;

    /// The Forges a person may sign in with, by name.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn sign_in_forges(&self) -> Result<Vec<ForgeRow>, Error>;

    /// The persisted Forge identities, including ones no longer offered for sign-in.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn forge_identities(&self) -> Result<Vec<ForgeIdentity>, Error>;

    /// Whether a sign-in Forge has ever been configured, including ones no longer offered.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn has_sign_in_forge_history(&self) -> Result<bool, Error>;

    /// Make a Forge one that a person may sign in with, as `forge` says; with a `secret`, that is the secret of its
    /// application from now on, and without one the secret it had is kept. The two are written together.
    ///
    /// # Errors
    /// [`Error::ForgeAuthority`] when the name was established for a different or unknown identity endpoint or kind;
    /// [`Error::Storage`] when the database fails.
    fn set_sign_in_forge(&self, forge: &ForgeRow, secret: Option<&Sealed>) -> Result<(), Error>;

    /// Stop offering a Forge, and forget its secret. Its name stays bound to its authority. Whether it was offered.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn remove_sign_in_forge(&self, name: &str) -> Result<bool, Error>;

    /// What the Factory is set to do: the defaults until a Factory admin says otherwise.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn settings(&self) -> Result<Settings, Error>;

    /// Set what the Factory does, replacing what was set.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn set_settings(&self, settings: &Settings) -> Result<(), Error>;

    /// A secret, sealed, by its name; `None` when there is none.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error>;

    /// Keep a secret under a name that has none: whether it was kept. A secret that is there is left as it is, so that of two Factories that
    /// make one at once, one wins and both read the winner.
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
        rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, jidoka_secrets::Error>,
    ) -> Result<usize, Error>;
}
