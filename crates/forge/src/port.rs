use jidoka_domain::intent::{VisibleId, contains_visible_id};
pub use jidoka_domain::merge::{CheckConclusion, CheckRun, MergeMethod, RepoRules};

/// One repository: its owner (a user, an organization or a GitLab group path) and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The owner, or the group path.
    pub owner: String,
    /// The repository's name.
    pub name: String,
}

/// Independently observed CI and native mergeability for the same candidate.
#[derive(Debug)]
pub struct MergeChecks {
    /// Checks bound to the candidate, or why that observation could not be made.
    pub runs: Result<Vec<CheckRun>, Error>,
    /// A native conflict can be known while the candidate's checks still have useful results.
    pub conflict: Option<String>,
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

/// Issue observations safe to pass to the Factory.
#[derive(Debug)]
pub struct OpenIssues {
    /// Complete open-issue listing, excluding confidential issues.
    pub shared: Result<Vec<Issue>, Error>,
    /// Confirmed confidential issues (open or closed), without titles, bodies, or labels.
    pub confidential: Vec<u64>,
    /// A closed-confidential scan may fail after some IDs were confirmed.
    pub confidential_incomplete: Option<Error>,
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

impl MergeRequest {
    /// Whether this request carries the exact marker of the recorded Intent.
    #[must_use]
    pub fn carries_intent(&self, id: &VisibleId) -> bool {
        contains_visible_id(&self.body, id) || contains_visible_id(&self.title, id)
    }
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

/// The immutable commit and root tree observed together at a branch tip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    /// Commit object id.
    pub sha: String,
    /// Root tree object id of that commit.
    pub tree: String,
}

/// Complete changed paths between the merge base and a candidate, and their ancestry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeFiles {
    /// Complete paths edited relative to the merge base, if the Forge could provide them.
    pub paths: Option<Vec<String>>,
    /// Whether the requested base is an ancestor of the candidate head.
    pub up_to_date: bool,
}

/// A Forge conversation with a stable identity within its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputThread {
    /// `issue`, `merge_request`, or `code`, optionally qualified with a native thread identity.
    pub source: String,
    /// Stable conversation id within the source.
    pub id: u64,
    /// User comments in thread order, starting with the root.
    pub comments: Vec<Comment>,
    /// Immutable Forge account ids keyed by comment id; history can lack a known author.
    pub author_ids: std::collections::BTreeMap<u64, String>,
    /// Whether the Forge reports the conversation as resolved (not an authorization decision).
    pub resolved: bool,
    /// Immutable account id of the native resolver, if the Forge supplies it.
    pub resolver_id: Option<String>,
    /// Last comment whose resolution the Forge attests, if observable.
    pub resolved_through: Option<u64>,
}

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The Forge cannot be reached, or is failing or overloaded for now.
    #[error("cannot reach the Forge: {0}")]
    Unreachable(String),
    /// The Forge refused the write for now because a native observation is still pending.
    #[error("waiting for the Forge: {0}")]
    Pending(String),
    /// The Forge refused the token, or the token may not do this.
    #[error("not allowed: {0}")]
    Denied(String),
    /// The issue is confidential; the Project cannot preserve the Forge's visibility.
    #[error("the Forge issue is confidential")]
    ConfidentialIssue,
    /// The Forge returned not found; it may hide a resource the credential cannot access.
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
    /// Find a unique write-capable deploy key with this exact title and public key.
    /// `None` means neither identity was present in the complete repository listing.
    ///
    /// # Errors
    /// [`Error`] if deploy keys are unsupported, the listing is incomplete, or either identity conflicts.
    fn find_deploy_key(
        &self,
        _repo: &Repo,
        _title: &str,
        _public_key: &str,
    ) -> Result<Option<u64>, Error> {
        Err(Error::Bad("deploy key lookup is unsupported".to_owned()))
    }

    /// Find a unique deploy key by the exact title and public key, regardless of its write access.
    /// `None` means neither identity was present in the complete repository listing.
    ///
    /// # Errors
    /// [`Error`] if deploy keys are unsupported, the listing is incomplete, or either identity conflicts.
    fn find_deploy_key_for_revocation(
        &self,
        _repo: &Repo,
        _title: &str,
        _public_key: &str,
    ) -> Result<Option<u64>, Error> {
        Err(Error::Bad("deploy key lookup is unsupported".to_owned()))
    }

    /// Create a write-capable deploy key on this repository. After an uncertain reply,
    /// reconcile with [`Self::find_deploy_key`] before trying to create it again.
    ///
    /// # Errors
    /// [`Error`] if the Forge refuses the write or does not confirm the requested key.
    fn register_deploy_key(
        &self,
        _repo: &Repo,
        _title: &str,
        _public_key: &str,
    ) -> Result<u64, Error> {
        Err(Error::Bad(
            "deploy key registration is unsupported".to_owned(),
        ))
    }

    /// Remove a deploy key by an id established for this repository.
    ///
    /// # Errors
    /// [`Error`] if revocation is unsupported or unconfirmed. Reconcile [`Error::NotFound`]
    /// with [`Self::find_deploy_key_for_revocation`]; the Forge may hide a refusal as 404.
    fn revoke_deploy_key(&self, _repo: &Repo, _id: u64) -> Result<(), Error> {
        Err(Error::Bad(
            "deploy key revocation is unsupported".to_owned(),
        ))
    }

    /// The open issues of a repository: not its merge requests.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached or refuses.
    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error>;

    /// Inspect open issues and report confirmed confidentiality separately from issue content.
    fn inspect_open_issues(&self, repo: &Repo) -> OpenIssues {
        OpenIssues {
            shared: self.open_issues(repo),
            confidential: Vec::new(),
            confidential_incomplete: None,
        }
    }

    /// Read an issue by number even when it is closed.
    ///
    /// # Errors
    /// [`Error`] if issue identity cannot be established.
    fn issue(&self, _repo: &Repo, _number: u64) -> Result<Issue, Error> {
        Err(Error::Bad("issue lookup is unavailable".to_owned()))
    }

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

    /// Read a text file at a full commit object id, or `None` if the file is absent there.
    ///
    /// # Errors
    /// [`Error`] if the immutable file lookup cannot be made.
    fn read_file_at(
        &self,
        _repo: &Repo,
        _commit: &str,
        _path: &str,
    ) -> Result<Option<String>, Error> {
        Err(Error::Bad(
            "immutable file lookup is unavailable".to_owned(),
        ))
    }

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

    /// Find the unique open merge request from `head_branch` of the same repository.
    ///
    /// # Errors
    /// [`Error`] if the listing is unavailable, cannot be qualified, or is ambiguous.
    fn find_merge_request(
        &self,
        repo: &Repo,
        head_branch: &str,
    ) -> Result<Option<MergeRequest>, Error>;

    /// When `base` is specified, find the unique open same-repository request targeting it.
    /// Without a base, prefer the unique open request, then the unique closed or merged request.
    ///
    /// # Errors
    /// [`Error`] if the listing is unavailable, cannot be qualified, or is ambiguous.
    fn find_branch_merge_request(
        &self,
        repo: &Repo,
        branch: &str,
        base: Option<&str>,
    ) -> Result<Option<MergeRequest>, Error> {
        if base.is_some() {
            return Err(Error::Bad(
                "base-scoped merge request lookup is unavailable".to_owned(),
            ));
        }
        self.find_merge_request(repo, branch)
    }

    /// Find the unique same-repository request for the branch bearing the Intent's visible id,
    /// regardless of state. Requests without that id are ignored.
    ///
    /// # Errors
    /// [`Error`] if the history cannot be checked or the result is ambiguous.
    fn find_merge_request_with_intent(
        &self,
        _repo: &Repo,
        _head_branch: &str,
        _visible_id: &str,
    ) -> Result<Option<MergeRequest>, Error> {
        Err(Error::Bad(
            "merge request history is unavailable".to_owned(),
        ))
    }

    /// Read a merge request by number.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached, refuses, or the merge request does not exist.
    fn merge_request(&self, repo: &Repo, number: u64) -> Result<MergeRequest, Error>;

    /// The actual merged source commit, or `None` if it cannot be confirmed.
    ///
    /// # Errors
    /// [`Error`] when the Forge cannot be reached, refuses, or returns an unexpected body.
    fn merged_source_head(&self, _repo: &Repo, _number: u64) -> Result<Option<String>, Error> {
        Err(Error::Bad("merged source head is unavailable".to_owned()))
    }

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

    /// Run `before_send` after adapter preflight reads, before the native merge write.
    ///
    /// # Errors
    /// The guard's refusal, or an error from [`Self::merge`].
    fn merge_if(
        &self,
        repo: &Repo,
        number: u64,
        expected_head_sha: &str,
        method: MergeMethod,
        before_send: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        before_send()?;
        self.merge(repo, number, expected_head_sha, method)
    }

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

    /// Read issue conversations and, when `mr` is known, merge request and code conversations.
    ///
    /// # Errors
    /// [`Error`] if a requested comment surface cannot be observed.
    fn input_threads(
        &self,
        _repo: &Repo,
        _issue: u64,
        _mr: Option<u64>,
    ) -> Result<Vec<InputThread>, Error> {
        Err(Error::Bad("Input threads are unavailable".to_owned()))
    }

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

    /// Read the repository's default branch without requiring access to its merge gates.
    ///
    /// # Errors
    /// [`Error`] if the Forge cannot identify the default branch.
    fn default_branch(&self, repo: &Repo) -> Result<String, Error> {
        self.repo_rules(repo).map(|rules| rules.default_branch)
    }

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

    /// Read checks for a candidate and its observed base, using request-scoped CI when required.
    ///
    /// # Errors
    /// [`Error`] if check observations are unavailable.
    fn merge_request_check_runs(
        &self,
        repo: &Repo,
        _number: u64,
        head_sha: &str,
        _base_sha: &str,
    ) -> Result<Vec<CheckRun>, Error> {
        self.check_runs(repo, head_sha)
    }

    /// Read checks and any independent conflict reported for the candidate.
    fn observe_merge_request_checks(
        &self,
        repo: &Repo,
        number: u64,
        head_sha: &str,
        base_sha: &str,
    ) -> MergeChecks {
        MergeChecks {
            runs: self.merge_request_check_runs(repo, number, head_sha, base_sha),
            conflict: None,
        }
    }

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
    fn branch_head_tree(&self, repo: &Repo, branch: &str) -> Result<Option<String>, Error> {
        Ok(self
            .branch_revision(repo, branch)?
            .map(|revision| revision.tree))
    }

    /// The commit and root tree of a branch tip, or `None` if the branch does not exist.
    ///
    /// # Errors
    /// [`Error`] if the Forge cannot attest both identities.
    fn branch_revision(&self, _repo: &Repo, _branch: &str) -> Result<Option<Revision>, Error> {
        Err(Error::Bad("branch revision is unavailable".to_owned()))
    }

    /// Compare immutable commits, reporting all paths (including both sides of renames)
    /// changed from the merge base to `head_sha`, and whether `base_sha` is an ancestor.
    ///
    /// # Errors
    /// [`Error`] when the ancestry or completeness of changed paths cannot be established.
    fn compare_for_merge(
        &self,
        _repo: &Repo,
        _base_sha: &str,
        _head_sha: &str,
    ) -> Result<MergeFiles, Error> {
        Err(Error::Bad("immutable comparison is unavailable".to_owned()))
    }
}

enum LookupKind<'a> {
    Open(Option<&'a str>),
    BranchHistory,
    Intent(VisibleId),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RequestMatch {
    Historical,
    Open,
    Intent,
}

/// Select a unique request after visiting every page of same-repository matches for a branch.
pub struct MergeRequestLookup<'a> {
    kind: LookupKind<'a>,
    best: Option<(RequestMatch, MergeRequest)>,
    ambiguous: bool,
}

impl<'a> MergeRequestLookup<'a> {
    const fn new(kind: LookupKind<'a>) -> Self {
        Self {
            kind,
            best: None,
            ambiguous: false,
        }
    }

    /// Select only an open request.
    pub const fn open() -> Self {
        Self::new(LookupKind::Open(None))
    }

    /// Select an open request targeting `base`, or, without a base, prefer open over historical.
    pub const fn branch_history(base: Option<&'a str>) -> Self {
        match base {
            Some(_) => Self::new(LookupKind::Open(base)),
            None => Self::new(LookupKind::BranchHistory),
        }
    }

    /// Select only requests bearing the exact Intent's visible id, in any state.
    pub fn with_intent(visible_id: &str) -> Result<Self, Error> {
        let id = VisibleId::parse(visible_id)
            .ok_or_else(|| Error::Bad("invalid Intent visible id".to_owned()))?;
        Ok(Self::new(LookupKind::Intent(id)))
    }

    /// Whether to list all states rather than only open requests.
    pub const fn includes_history(&self) -> bool {
        !matches!(self.kind, LookupKind::Open(_))
    }

    /// Consider a request whose branch and repository have already been verified.
    pub fn consider(&mut self, mr: MergeRequest) {
        let priority = match &self.kind {
            LookupKind::Open(Some(base)) if mr.base_branch != *base => return,
            LookupKind::Intent(id) => {
                if !mr.carries_intent(id) {
                    return;
                }
                RequestMatch::Intent
            }
            LookupKind::Open(_) | LookupKind::BranchHistory
                if mr.state == MergeRequestState::Open =>
            {
                RequestMatch::Open
            }
            LookupKind::BranchHistory => RequestMatch::Historical,
            LookupKind::Open(_) => return,
        };
        match self
            .best
            .as_ref()
            .map_or(std::cmp::Ordering::Greater, |(best, _)| priority.cmp(best))
        {
            std::cmp::Ordering::Greater => {
                self.best = Some((priority, mr));
                self.ambiguous = false;
            }
            std::cmp::Ordering::Equal => self.ambiguous = true,
            std::cmp::Ordering::Less => {}
        }
    }

    /// Return the best match, failing if there is more than one at the same priority.
    pub fn finish(self) -> Result<Option<MergeRequest>, Error> {
        let Some((priority, request)) = self.best else {
            return Ok(None);
        };
        if self.ambiguous {
            return Err(Error::Conflict(
                match priority {
                    RequestMatch::Intent => "multiple merge requests claim the same Intent",
                    RequestMatch::Open => "multiple open merge requests for the branch",
                    RequestMatch::Historical => "multiple historical merge requests for the branch",
                }
                .to_owned(),
            ));
        }
        Ok(Some(request))
    }
}

/// Read a required JSON field by pointer.
///
/// # Errors
/// [`Error::Bad`] when the field is missing or null.
pub fn required_value<'a>(
    value: &'a serde_json::Value,
    pointer: &str,
) -> Result<&'a serde_json::Value, Error> {
    value
        .pointer(pointer)
        .filter(|value| !value.is_null())
        .ok_or_else(|| Error::Bad(format!("expected a value at {pointer}")))
}

/// Require a JSON array at `pointer`.
///
/// # Errors
/// [`Error::Bad`] when the field is unavailable or not an array.
pub fn required_array<'a>(
    value: &'a serde_json::Value,
    pointer: &str,
) -> Result<&'a [serde_json::Value], Error> {
    json_array(required_value(value, pointer)?, pointer)
}

/// Read a required nonempty text field.
///
/// # Errors
/// [`Error::Bad`] if the field is missing, empty, or not text.
pub fn required_text<'a>(value: &'a serde_json::Value, pointer: &str) -> Result<&'a str, Error> {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| Error::Bad(format!("expected nonempty text at {pointer}")))
}

/// Validate that a ref is a full Git object identity, not a mutable name.
///
/// # Errors
/// [`Error::Bad`] if `sha` is not a full object identity.
pub fn require_commit_sha(sha: &str) -> Result<(), Error> {
    if matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(Error::Bad("a full commit SHA is required".to_owned()))
    }
}

/// Paths and their immutable Git object identities and modes.
pub type TreeFiles = std::collections::BTreeMap<String, (String, String)>;

/// A tree comparison sees both sides of a rename as separate path changes.
#[must_use]
pub fn changed_tree_paths(mut before: TreeFiles, after: TreeFiles) -> Vec<String> {
    let mut paths = Vec::new();
    for (path, entry) in after {
        if before.remove(&path).as_ref() != Some(&entry) {
            paths.push(path);
        }
    }
    paths.extend(before.into_keys());
    paths
}

/// The numeric half of an opaque thread identity. Keep the opaque id in `source`, too.
#[must_use]
pub fn thread_id(native_id: &str) -> u64 {
    native_id.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    }) & 0x7fff_ffff_ffff_ffff
}

/// Record an immutable author account id supplied by the Forge.
///
/// # Errors
/// [`Error::Bad`] if the comment id already has an author recorded or an open Input lacks one.
pub fn record_input_author(
    ids: &mut std::collections::BTreeMap<u64, String>,
    comment_id: u64,
    author_id: Option<u64>,
    resolved: bool,
) -> Result<(), Error> {
    let std::collections::btree_map::Entry::Vacant(slot) = ids.entry(comment_id) else {
        return Err(Error::Bad("duplicate Forge Input comment".to_owned()));
    };
    if let Some(author) = author_id.filter(|id| *id != 0) {
        slot.insert(author.to_string());
    } else if !resolved {
        return Err(Error::Bad(format!(
            "comment {comment_id} has no immutable author id"
        )));
    }
    Ok(())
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
        .ok_or_else(|| Error::Bad(format!("a list of {what} was expected")))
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

#[cfg(test)]
mod tests {
    use super::{Error, record_input_author};
    use std::collections::BTreeMap;

    #[test]
    fn duplicate_input_author_rows_preserve_the_first_actor() {
        let mut ids = BTreeMap::new();
        record_input_author(&mut ids, 7, Some(19), false).unwrap();

        for author in [Some(19), Some(23), None, Some(0)] {
            assert!(matches!(
                record_input_author(&mut ids, 7, author, true),
                Err(Error::Bad(message)) if message == "duplicate Forge Input comment"
            ));
            assert_eq!(ids.get(&7).map(String::as_str), Some("19"));
        }
    }

    #[test]
    fn only_history_can_lack_an_input_author() {
        let mut ids = BTreeMap::new();
        for author in [None, Some(0)] {
            record_input_author(&mut ids, 7, author, true).unwrap();
            assert!(matches!(
                record_input_author(&mut ids, 8, author, false),
                Err(Error::Bad(_))
            ));
        }
        assert!(ids.is_empty());
    }
}
