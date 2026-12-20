pub use jidoka_domain::merge::{CheckConclusion, CheckRun, MergeMethod, RepoRules};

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

/// Lifecycle state of a merge request on a Forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeRequestState {
    /// Open (draft or ready for review).
    Open,
    /// Merged into its base branch.
    Merged,
    /// Closed without merging.
    Closed,
}

/// A merge request (pull request on GitHub/Forgejo) as the Forge shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    /// Its number in the repository (GitLab's `iid`).
    pub number: u64,
    /// Its title.
    pub title: String,
    /// Its body text.
    pub body: String,
    /// Source branch name.
    pub head_branch: String,
    /// Target branch name.
    pub base_branch: String,
    /// Current head commit SHA.
    pub head_sha: String,
    /// Whether it is currently a draft / WIP merge request.
    pub draft: bool,
    /// Current lifecycle state.
    pub state: MergeRequestState,
}

/// A comment on a Forge issue or merge request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// Comment id on the Forge (used for in-place Status comment updates and Input deduplication).
    pub id: u64,
    /// Author login / username.
    pub author: String,
    /// Comment body text.
    pub body: String,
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
    /// The merge or write conflicted with current Forge state (such as a head SHA mismatch or merge conflict).
    #[error("conflict: {0}")]
    Conflict(String),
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

    /// Open a merge request from `head_branch` into `base_branch` (draft or ready).
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached, refuses, or conflicts.
    fn open_merge_request(
        &self,
        repo: &Repo,
        head_branch: &str,
        base_branch: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<MergeRequest, Error>;

    /// Find the open merge request for `head_branch`, if one exists (used for ADR 0015 reconciliation).
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn find_merge_request(
        &self,
        repo: &Repo,
        head_branch: &str,
    ) -> Result<Option<MergeRequest>, Error>;

    /// Read a merge request by number.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached, refuses, or the merge request does not exist.
    fn merge_request(&self, repo: &Repo, number: u64) -> Result<MergeRequest, Error>;

    /// Mark a draft merge request ready for review.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn mark_ready(&self, repo: &Repo, number: u64) -> Result<(), Error>;

    /// Merge a merge request using `method`, requiring its head commit to match `expected_head_sha`.
    ///
    /// # Errors
    /// [`Error::Conflict`] on head SHA mismatch or merge conflict, or other [`Error`] on failure.
    fn merge(
        &self,
        repo: &Repo,
        number: u64,
        expected_head_sha: &str,
        method: MergeMethod,
    ) -> Result<(), Error>;

    /// Add a comment to a merge request (defaults to [`Self::comment`] on Forges where merge requests share issue comments).
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn comment_merge_request(&self, repo: &Repo, number: u64, body: &str) -> Result<(), Error> {
        self.comment(repo, number, body)
    }

    /// List comments on an issue or merge request in chronological order.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn list_comments(&self, repo: &Repo, number: u64) -> Result<Vec<Comment>, Error>;

    /// Update an existing comment body in place (used for rewriting the Status comment).
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn update_comment(
        &self,
        repo: &Repo,
        number: u64,
        comment_id: u64,
        body: &str,
    ) -> Result<(), Error>;

    /// Read repository and default-branch protection rules (allowed merge methods, required checks, signed-commit and up-to-date rules).
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn repo_rules(&self, repo: &Repo) -> Result<RepoRules, Error>;

    /// List CI check runs reported for commit `head_sha`.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn check_runs(&self, repo: &Repo, head_sha: &str) -> Result<Vec<CheckRun>, Error>;

    /// List relative file paths changed by merge request `number` (for Guarded-path checks).
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn merge_request_files(&self, repo: &Repo, number: u64) -> Result<Vec<String>, Error>;

    /// Read the git tree SHA of the head commit on `branch` (used to verify `wrq` Evidence content hashes).
    /// Returns `Ok(None)` if the branch does not exist on the Forge.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached, refuses, or returns an unexpected body.
    fn branch_head_tree(&self, repo: &Repo, branch: &str) -> Result<Option<String>, Error>;
}

/// What an adapter does with an HTTP failure, the same on every Forge. A Forge that is overloaded or failing (429, 5xx) has not answered: it
/// is out of reach for now, as when it cannot be connected to.
#[must_use]
pub fn from_status(status: u16, what: &str) -> Error {
    match status {
        401 | 403 => Error::Denied(what.to_owned()),
        404 => Error::NotFound(what.to_owned()),
        409 => Error::Conflict(what.to_owned()),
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

/// Require `value` to be a JSON array, returning [`Error::Bad`] otherwise.
///
/// # Errors
/// [`Error::Bad`] when `value` is not a JSON array.
pub fn json_array<'a>(
    value: &'a serde_json::Value,
    what: &str,
) -> Result<&'a [serde_json::Value], Error> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| Error::Bad(format!("a list of {what} was expected: {value}")))
}

/// Convert HTTP 405/422 merge refusals from [`from_status`] into [`Error::Conflict`].
#[must_use]
pub fn map_merge_conflict(error: Error) -> Error {
    match error {
        Error::Bad(msg) if msg.contains("HTTP 405") || msg.contains("HTTP 422") => {
            Error::Conflict(msg)
        }
        other => other,
    }
}

/// Strip a leading `"Draft: "` or `"WIP: "` prefix (case-insensitive) from a merge request title.
#[must_use]
pub fn strip_draft_prefix(title: &str) -> &str {
    let trimmed = title.trim_start();
    for prefix in ["Draft:", "WIP:", "draft:", "wip:"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    trimmed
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
