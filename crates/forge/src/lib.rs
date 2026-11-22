//! The Forge port: what the Factory and an Outpost do on a Forge, drawn from what the three Forges share
//! ([the research](../../../docs/research/forge-apis.md)). Rights on a Forge are shown by a token; the port is blocking, as the other ports are.

/// One repository: its owner (a user, an organization or a GitLab group path) and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The owner, or the group path.
    pub owner: String,
    /// The repository's name.
    pub name: String,
}

/// An issue as the Forge shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// Its number in the repository (GitLab's `iid`).
    pub number: u64,
    /// Its title.
    pub title: String,
    /// Its text.
    pub body: String,
    /// The names of its labels.
    pub labels: Vec<String>,
    /// Whether it is open.
    pub open: bool,
}

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The Forge cannot be reached.
    #[error("cannot reach the Forge: {0}")]
    Unreachable(String),
    /// The Forge refused the token, or the token may not do this.
    #[error("not allowed: {0}")]
    Denied(String),
    /// There is no such repository or issue.
    #[error("not found: {0}")]
    NotFound(String),
    /// The Forge answered something this adapter cannot read, or with another failure.
    #[error("the Forge answered badly: {0}")]
    Bad(String),
}

/// A repository's Forge.
pub trait Forge: Send + Sync {
    /// The open issues of a repository: not its merge requests.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error>;

    /// Create an issue.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn create_issue(&self, repo: &Repo, title: &str, body: &str) -> Result<Issue, Error>;

    /// Add a comment to an issue.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn comment(&self, repo: &Repo, number: u64, body: &str) -> Result<(), Error>;

    /// Make the labels of an issue exactly `labels`.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn set_labels(&self, repo: &Repo, number: u64, labels: &[String]) -> Result<(), Error>;

    /// Close an issue.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn close(&self, repo: &Repo, number: u64) -> Result<(), Error>;
}

/// What an adapter does with an HTTP failure, the same on every Forge.
#[must_use]
pub fn from_status(status: u16, what: &str) -> Error {
    match status {
        401 | 403 => Error::Denied(what.to_owned()),
        404 => Error::NotFound(what.to_owned()),
        other => Error::Bad(format!("{what}: HTTP {other}")),
    }
}

pub mod http;

/// The most pages an adapter reads of one listing: a Forge, or something in front of it, that never ends a listing is an error, not a poll
/// that never returns.
pub const MAX_PAGES: usize = 200;
