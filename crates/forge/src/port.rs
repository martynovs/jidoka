use jidoka_domain::checks::Run;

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
    /// The Forge cannot be reached, or is failing or overloaded for now.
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

    /// The text of a file of the repository, on its default branch; `None` when there is no such file.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses, or answers with what is not a text file.
    fn read_file(&self, repo: &Repo, path: &str) -> Result<Option<String>, Error>;

    /// Every run of every check on the commit `head`, the ones a rerun superseded too.
    ///
    /// A Forge that has no checks to read (Forgejo and GitLab report statuses and pipelines) answers [`Error::Bad`] and not an empty list,
    /// which would read as no check to wait for.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses, or has no checks to read.
    fn check_runs(&self, repo: &Repo, head: &str) -> Result<Vec<Run>, Error> {
        let _ = (repo, head);
        Err(Error::Bad(
            "this Forge's checks are not read by this adapter".to_owned(),
        ))
    }
}

/// What an adapter does with an HTTP failure, the same on every Forge. A Forge that is overloaded or failing (429, 5xx) has not answered: it
/// is out of reach for now, as when it cannot be connected to.
#[must_use]
pub fn from_status(status: u16, what: &str) -> Error {
    match status {
        401 | 403 => Error::Denied(what.to_owned()),
        404 => Error::NotFound(what.to_owned()),
        429 | 500..=599 => Error::Unreachable(format!("{what}: HTTP {status}")),
        other => Error::Bad(format!("{what}: HTTP {other}")),
    }
}

/// The most pages an adapter reads of one listing: a Forge, or something in front of it, that never ends a listing is an error, not a poll
/// that never returns.
pub const MAX_PAGES: usize = 200;

/// The text of a file as the contents operation of a Forge answers it, which is the same on all three: an object with the file's `content`,
/// base64 in lines. A directory, which they answer as a list, is no file.
///
/// # Errors
/// [`Error::Bad`] when the answer is not an object with base64 content that is text.
pub fn file_of(answer: &serde_json::Value, what: &str) -> Result<Option<String>, Error> {
    use base64::Engine as _;
    if answer.is_array() {
        return Ok(None);
    }
    let content = answer
        .get("content")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| Error::Bad(format!("{what}: no content in the answer")))?;
    if answer.get("encoding").and_then(serde_json::Value::as_str) != Some("base64") {
        return Err(Error::Bad(format!("{what}: the content is not base64")));
    }
    let packed: String = content.split_whitespace().collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(packed)
        .map_err(|error| Error::Bad(format!("{what}: {error}")))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| Error::Bad(format!("{what}: not text: {error}")))
}

/// A path of a repository as one or more segments of a URL: each segment percent-encoded, the slashes kept.
#[must_use]
pub fn path_segments(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            segment
                .bytes()
                .map(|byte| match byte {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                        char::from(byte).to_string()
                    }
                    other => format!("%{other:02X}"),
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("/")
}
