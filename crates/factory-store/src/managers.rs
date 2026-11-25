//! The authorizations of Managers ([ADR 0012](../../../docs/adr/0012-people-authenticate-with-passkeys-and-the-factory-approves-each-manager.md)):
//! an Outpost asks, for its owner's Manager, to act on some Projects for some minutes; the owner approves with a passkey, and the Outpost is
//! then given a token that is good until the time the approval and the minutes make. The Factory keeps the request and the SHA-256 of the
//! token, and no more.

use jidoka_auth::UserId;

use crate::Error;

/// How far the owner has answered a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent {
    /// The owner has not answered.
    Pending,
    /// The owner approved it at the time, with the User that did.
    Approved {
        /// Who approved.
        by: UserId,
        /// When, in milliseconds since the epoch.
        at: i64,
    },
    /// The owner refused it.
    Denied,
    /// The owner approved it, and ended it before its time: its token, taken or not, is no more.
    Ended,
}

/// A request for the authorization of a Manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerRequest {
    /// Its id: what the owner's browser names it by.
    pub id: String,
    /// The Outpost that asked, and that the token is bound to.
    pub outpost: String,
    /// The Projects the Manager may act on, sorted.
    pub projects: Vec<String>,
    /// How many minutes the authorization lasts from the approval.
    pub minutes: u32,
    /// When it was asked.
    pub created: i64,
    /// Whether the owner answered.
    pub consent: Consent,
    /// Whether the Outpost has taken its token.
    pub taken: bool,
}

impl ManagerRequest {
    /// When the owner approved it, none if they have not or it has been ended or refused since.
    #[must_use]
    pub fn approved_at(&self) -> Option<i64> {
        match self.consent {
            Consent::Approved { at, .. } => Some(at),
            _ => None,
        }
    }
}

/// The Manager that a token stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manager {
    /// The request the token was issued for.
    pub request: String,
    /// The Outpost it is bound to.
    pub outpost: String,
    /// The User that approved it: the Manager has exactly their Access.
    pub user: UserId,
    /// The Projects it may act on.
    pub projects: Vec<String>,
}

/// The requests and the tokens.
pub trait Managers: Send + Sync {
    /// Keep a request that the owner has not answered.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails or the id is taken.
    fn open_request(&self, request: &ManagerRequest) -> Result<(), Error>;

    /// A request, `None` when there is none of that id.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn manager_request(&self, id: &str) -> Result<Option<ManagerRequest>, Error>;

    /// The requests that the owner has not answered, oldest first.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn pending_requests(&self) -> Result<Vec<ManagerRequest>, Error>;

    /// The owner answers a request that was not answered: approved by a User, or refused (`by` none). Whether it was answered now.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn answer_request(&self, id: &str, by: Option<UserId>, at: i64) -> Result<bool, Error>;

    /// The Outpost that asked takes its token, once: kept as its hash, good until the minutes have passed from the approval. Whether it was
    /// issued: not for another Outpost, a request that is not approved, one whose token was taken, or one that has run out.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn issue_token(&self, id: &str, outpost: &str, hash: &str, at: i64) -> Result<bool, Error>;

    /// The authorizations that are approved and have not run out or ended at `at`, oldest first.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn live_requests(&self, at: i64) -> Result<Vec<ManagerRequest>, Error>;

    /// The owner ends an authorization that is approved and has not ended: its token stands for no Manager from then on. Whether it was ended
    /// now.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn end_request(&self, id: &str) -> Result<bool, Error>;

    /// The Manager that a token stands for at `at`: none when the hash is no token's, the token is another Outpost's, or its time has passed.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn manager_of(&self, hash: &str, outpost: &str, at: i64) -> Result<Option<Manager>, Error>;
}
