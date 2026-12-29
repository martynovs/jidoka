use std::collections::{BTreeMap, BTreeSet};

use jidoka_forge::http::{Client, ConditionalCache, DeployKeyApi, DeployKeys};
use jidoka_forge::{
    CheckConclusion, CheckRun, Comment, Error, Forge, InputThread, Issue, MergeChecks, MergeFiles,
    MergeMethod, MergeRequest, MergeRequestLookup, MergeRequestState, OpenIssues, Repo, RepoRules,
    Revision, TreeFiles, changed_tree_paths, json_array, map_merge_conflict, path_segments,
    record_input_author, require_commit_sha, required_array, required_text, strip_draft_prefix,
    thread_id,
};
use serde_json::{Value, json};
use sha2::Digest;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const PAGE: usize = 100;

/// A GitLab at `base`, reached with a token.
pub struct Gitlab {
    client: Client,
    cache: ConditionalCache,
}

impl Gitlab {
    /// The instance at `base` (`https://gitlab.example.com`), used with `token`.
    #[must_use]
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            client: Client::new(
                &format!("{}/api/v4", base.trim_end_matches('/')),
                ("PRIVATE-TOKEN", token.to_owned()),
            ),
            cache: ConditionalCache::default(),
        }
    }
}

/// The project as GitLab names it in a path: `group/name`, with the slash encoded.
fn project(repo: &Repo) -> String {
    format!(
        "/projects/{}%2F{}",
        repo.owner.replace('/', "%2F"),
        repo.name
    )
}

fn issue_is_confidential(value: &Value) -> Result<bool, Error> {
    value
        .get("confidential")
        .and_then(Value::as_bool)
        .ok_or_else(|| Error::Bad("GitLab did not establish issue visibility".to_owned()))
}

impl Gitlab {
    fn public_issue(&self, repo: &Repo, number: u64) -> Result<Value, Error> {
        let issue = self
            .client
            .call("GET", &format!("{}/issues/{number}", project(repo)), None)?;
        if issue_is_confidential(&issue)? {
            return Err(Error::ConfidentialIssue);
        }
        Ok(issue)
    }

    fn visit_issue_pages(
        &self,
        query: &str,
        mut visit: impl FnMut(&Value) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for page in 1..=jidoka_forge::MAX_PAGES {
            let path = format!("{query}&per_page={PAGE}&page={page}");
            let listing = self.cache.get(&self.client, &path)?;
            let items = listing
                .as_array()
                .ok_or_else(|| Error::Bad("GitLab did not return a list of issues".to_owned()))?;
            if items.is_empty() {
                return Ok(());
            }
            for item in items {
                visit(item)?;
            }
        }
        Err(Error::Bad(format!(
            "more than {} pages",
            jidoka_forge::MAX_PAGES
        )))
    }

    fn list_issues(&self, repo: &Repo, include_closed: bool) -> OpenIssues {
        let project = project(repo);
        let mut shared = Vec::new();
        let mut confidential = BTreeSet::new();
        let open = self.visit_issue_pages(&format!("{project}/issues?state=opened"), |item| {
            if issue_is_confidential(item)? {
                confidential.insert(issue_number(item)?);
            } else {
                shared.push(issue_of(item)?);
            }
            Ok(())
        });
        let confidential_incomplete = if include_closed {
            // The filter narrows the Issues index, but only the row's flag proves visibility.
            self.visit_issue_pages(
                &format!("{project}/issues?state=closed&confidential=true"),
                |item| {
                    if issue_is_confidential(item)? {
                        confidential.insert(issue_number(item)?);
                    }
                    Ok(())
                },
            )
            .err()
        } else {
            None
        };
        let shared = open.map(|()| {
            // An issue can change visibility between pages or listings. Confidential wins.
            if !confidential.is_empty() {
                shared.retain(|issue| !confidential.contains(&issue.number));
            }
            shared
        });
        OpenIssues {
            shared,
            confidential: if include_closed {
                confidential.into_iter().collect()
            } else {
                Vec::new()
            },
            confidential_incomplete,
        }
    }
}

fn issue_number(value: &Value) -> Result<u64, Error> {
    value
        .get("iid")
        .and_then(Value::as_u64)
        .filter(|number| *number > 0)
        .ok_or_else(|| Error::Bad("GitLab issue without an iid".to_owned()))
}

fn issue_of(value: &Value) -> Result<Issue, Error> {
    Ok(Issue {
        number: issue_number(value)?,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Bad("GitLab issue without a title".to_owned()))?
            .to_owned(),
        body: value
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        labels: value
            .get("labels")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |labels| {
                labels
                    .iter()
                    .filter_map(|label| label.as_str().map(str::to_owned))
                    .collect()
            }),
        open: value.get("state").and_then(Value::as_str) == Some("opened"),
    })
}

impl Forge for Gitlab {
    fn find_deploy_key(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<Option<u64>, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Gitlab)?.find(title, public_key)
    }

    fn find_deploy_key_for_revocation(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<Option<u64>, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Gitlab)?
            .find_for_revocation(title, public_key)
    }

    fn register_deploy_key(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<u64, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Gitlab)?.register(title, public_key)
    }

    fn revoke_deploy_key(&self, repo: &Repo, id: u64) -> Result<(), Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Gitlab)?.revoke(id)
    }

    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        self.list_issues(repo, false).shared
    }

    fn inspect_open_issues(&self, repo: &Repo) -> OpenIssues {
        self.list_issues(repo, true)
    }

    fn issue(&self, repo: &Repo, number: u64) -> Result<Issue, Error> {
        issue_of(&self.public_issue(repo, number)?)
    }

    fn create_issue(&self, repo: &Repo, title: &str, body: &str) -> Result<Issue, Error> {
        let created = self.client.call(
            "POST",
            &format!("{}/issues", project(repo)),
            Some(&json!({"title": title, "description": body})),
        )?;
        issue_of(&created)
    }

    fn comment(&self, repo: &Repo, number: u64, body: &str) -> Result<(), Error> {
        self.client
            .call(
                "POST",
                &format!("{}/issues/{number}/notes", project(repo)),
                Some(&json!({"body": body})),
            )
            .map(drop)
    }

    fn set_labels(&self, repo: &Repo, number: u64, labels: &[String]) -> Result<(), Error> {
        self.client
            .call(
                "PUT",
                &format!("{}/issues/{number}", project(repo)),
                Some(&json!({"labels": labels.join(",")})),
            )
            .map(drop)
    }

    fn close(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        self.client
            .call(
                "PUT",
                &format!("{}/issues/{number}", project(repo)),
                Some(&json!({"state_event": "close"})),
            )
            .map(drop)
    }

    fn read_file(&self, repo: &Repo, file: &str) -> Result<Option<String>, Error> {
        self.read_contents(repo, file, "HEAD")
    }

    fn read_file_at(&self, repo: &Repo, commit: &str, file: &str) -> Result<Option<String>, Error> {
        require_commit_sha(commit)?;
        self.read_contents(repo, file, commit)
    }

    fn open_merge_request(
        &self,
        repo: &Repo,
        head_branch: &str,
        base_branch: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<MergeRequest, Error> {
        let mr_title = if draft && !title.starts_with("Draft:") {
            format!("Draft: {title}")
        } else {
            title.to_owned()
        };
        let created = self
            .client
            .call(
                "POST",
                &format!("{}/merge_requests", project(repo)),
                Some(&json!({
                    "source_branch": head_branch,
                    "target_branch": base_branch,
                    "title": mr_title,
                    "description": body,
                })),
            )
            .map_err(map_merge_conflict)?;
        mr_of(&created)
    }

    fn find_merge_request(
        &self,
        repo: &Repo,
        head_branch: &str,
    ) -> Result<Option<MergeRequest>, Error> {
        self.find_request(repo, head_branch, MergeRequestLookup::open())
    }

    fn find_branch_merge_request(
        &self,
        repo: &Repo,
        branch: &str,
        base: Option<&str>,
    ) -> Result<Option<MergeRequest>, Error> {
        self.find_request(repo, branch, MergeRequestLookup::branch_history(base))
    }

    fn find_merge_request_with_intent(
        &self,
        repo: &Repo,
        head_branch: &str,
        visible_id: &str,
    ) -> Result<Option<MergeRequest>, Error> {
        self.find_request(
            repo,
            head_branch,
            MergeRequestLookup::with_intent(visible_id)?,
        )
    }

    fn merge_request(&self, repo: &Repo, number: u64) -> Result<MergeRequest, Error> {
        let value = self.client.call(
            "GET",
            &format!("{}/merge_requests/{number}", project(repo)),
            None,
        )?;
        mr_of(&value)
    }

    fn merged_source_head(&self, repo: &Repo, number: u64) -> Result<Option<String>, Error> {
        let value = self.client.call(
            "GET",
            &format!("{}/merge_requests/{number}", project(repo)),
            None,
        )?;
        self.confirm_merged_source(repo, &value)
    }

    fn mark_ready(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        let mr = self.merge_request(repo, number)?;
        let title = strip_draft_prefix(&mr.title).to_owned();
        self.client
            .call(
                "PUT",
                &format!("{}/merge_requests/{number}", project(repo)),
                Some(&json!({"title": title})),
            )
            .map(drop)
    }

    fn merge(
        &self,
        repo: &Repo,
        number: u64,
        expected_head_sha: &str,
        method: MergeMethod,
    ) -> Result<(), Error> {
        self.merge_if(repo, number, expected_head_sha, method, &mut || Ok(()))
    }

    fn merge_if(
        &self,
        repo: &Repo,
        number: u64,
        expected_head_sha: &str,
        method: MergeMethod,
        before_send: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if expected_head_sha.is_empty() {
            return Err(Error::Conflict(
                "merge requires an expected source head".to_owned(),
            ));
        }
        let squash = method == MergeMethod::Squash;
        let request_path = format!("{}/merge_requests/{number}", project(repo));
        let mr = self.merge_candidate(&request_path, expected_head_sha)?;
        require_merge_status(
            required_text(&mr, "/detailed_merge_status")?,
            &["mergeable"],
        )?;
        // GitLab's merge action applies `squash: true` but does not clear
        // an existing squash setting when given false.
        if !squash && mr.get("squash_on_merge").and_then(Value::as_bool) != Some(false) {
            return Err(Error::Bad(
                "GitLab cannot attest that this merge will not squash".to_owned(),
            ));
        }
        before_send()?;
        let answer = self
            .client
            .call(
                "PUT",
                &format!("{request_path}/merge"),
                Some(&json!({
                    "sha": expected_head_sha,
                    "squash": squash,
                    "auto_merge": false,
                })),
            )
            .map_err(map_merge_conflict)?;
        if answer.get("state").and_then(Value::as_str) == Some("merged") {
            if answer.get("sha").and_then(Value::as_str) == Some(expected_head_sha) {
                return Ok(());
            }
            return Err(Error::Conflict(
                "GitLab returned a merged request with a different source".to_owned(),
            ));
        }
        Err(Error::Bad(
            "GitLab has not confirmed the merged source commit".to_owned(),
        ))
    }

    fn comment_merge_request(&self, repo: &Repo, number: u64, body: &str) -> Result<(), Error> {
        self.client
            .call(
                "POST",
                &format!("{}/merge_requests/{number}/notes", project(repo)),
                Some(&json!({"body": body})),
            )
            .map(drop)
    }

    fn list_comments(&self, repo: &Repo, number: u64) -> Result<Vec<Comment>, Error> {
        let listing = self.client.call(
            "GET",
            &format!(
                "{}/merge_requests/{number}/notes?per_page={PAGE}",
                project(repo)
            ),
            None,
        )?;
        let items = listing
            .as_array()
            .ok_or_else(|| Error::Bad(format!("a list of notes was expected: {listing}")))?;
        items.iter().map(comment_of).collect()
    }

    fn input_threads(
        &self,
        repo: &Repo,
        issue: u64,
        mr: Option<u64>,
    ) -> Result<Vec<InputThread>, Error> {
        self.public_issue(repo, issue)?;
        let prefix = project(repo);
        let mut threads = Vec::new();
        let mut note_ids = BTreeSet::new();
        for (resource, number, source) in std::iter::once(("issues", issue, "issue"))
            .chain(mr.map(|number| ("merge_requests", number, "merge_request")))
        {
            self.visit_pages(
                &format!("{prefix}/{resource}/{number}/discussions?"),
                |item| {
                    if let Some(thread) = discussion_of(item, source, &mut note_ids)? {
                        threads.push(thread);
                    }
                    Ok(())
                },
            )?;
        }
        // Visibility can change while the discussion pages are being read.
        self.public_issue(repo, issue)?;
        Ok(threads)
    }

    fn update_comment(
        &self,
        repo: &Repo,
        number: u64,
        comment_id: u64,
        body: &str,
    ) -> Result<(), Error> {
        self.client
            .call(
                "PUT",
                &format!(
                    "{}/merge_requests/{number}/notes/{comment_id}",
                    project(repo)
                ),
                Some(&json!({"body": body})),
            )
            .map(drop)
    }

    fn default_branch(&self, repo: &Repo) -> Result<String, Error> {
        let info = self.client.call("GET", &project(repo), None)?;
        Ok(required_text(&info, "/default_branch")?.to_owned())
    }

    fn repo_rules(&self, repo: &Repo) -> Result<RepoRules, Error> {
        let info = self.client.call("GET", &project(repo), None)?;
        let default_branch = required_text(&info, "/default_branch")?.to_owned();
        let (method, require_up_to_date) = match required_text(&info, "/merge_method")? {
            "merge" => (MergeMethod::Merge, false),
            "rebase_merge" => (MergeMethod::Merge, true),
            "ff" => (MergeMethod::FastForward, true),
            method => {
                return Err(Error::Bad(format!(
                    "unsupported GitLab merge method {method}"
                )));
            }
        };
        let squash_option = required_text(&info, "/squash_option")?;
        let mut allowed = match squash_option {
            "never" => vec![method],
            "always" => vec![MergeMethod::Squash],
            "default_on" | "default_off" => vec![method, MergeMethod::Squash],
            option => {
                return Err(Error::Bad(format!(
                    "unsupported GitLab squash option {option}"
                )));
            }
        };
        let required_checks = if info
            .get("only_allow_merge_if_pipeline_succeeds")
            .and_then(Value::as_bool)
            .ok_or_else(|| Error::Bad("GitLab pipeline requirement unavailable".to_owned()))?
        {
            vec!["pipeline".to_owned()]
        } else {
            Vec::new()
        };
        let require_signed_commits = self.requires_signed_commits(repo)?;
        if require_signed_commits {
            // The push rule is visible, but does not attest that GitLab will sign the merge.
            allowed.clear();
        }
        Ok(RepoRules {
            default_branch,
            allowed_merge_methods: allowed,
            required_checks,
            require_up_to_date,
            require_signed_commits,
        })
    }

    fn check_runs(&self, repo: &Repo, head_sha: &str) -> Result<Vec<CheckRun>, Error> {
        let mut checks = Vec::new();
        let query = format!(
            "{}/repository/commits/{head_sha}/statuses?all=true",
            project(repo)
        );
        self.visit_pages(&query, |item| {
            checks.push(gitlab_status_of(item, checks.len())?);
            Ok(())
        })?;
        Ok(checks)
    }

    fn merge_request_check_runs(
        &self,
        repo: &Repo,
        number: u64,
        head_sha: &str,
        base_sha: &str,
    ) -> Result<Vec<CheckRun>, Error> {
        let MergeChecks { runs, conflict } =
            self.observe_merge_request_checks(repo, number, head_sha, base_sha);
        match conflict {
            Some(message) => Err(Error::Conflict(message)),
            None => runs,
        }
    }

    fn observe_merge_request_checks(
        &self,
        repo: &Repo,
        number: u64,
        head_sha: &str,
        base_sha: &str,
    ) -> MergeChecks {
        let mr = match self.merge_candidate(
            &format!("{}/merge_requests/{number}", project(repo)),
            head_sha,
        ) {
            Ok(mr) => mr,
            Err(error) => {
                return MergeChecks {
                    runs: Err(error),
                    conflict: None,
                };
            }
        };
        let status = required_text(&mr, "/detailed_merge_status");
        let conflict = matches!(status, Ok("conflict")).then(|| {
            format!(
                "GitLab merge request {}/{}!{number} has a merge conflict at source head {head_sha}",
                repo.owner, repo.name
            )
        });
        // A native hold can hide CI in detailed_merge_status. Observe the
        // selected pipeline independently; merge() still requires mergeable.
        let runs = status.and_then(|status| {
            require_merge_status(
                status,
                &[
                    "mergeable",
                    "conflict",
                    "ci_must_pass",
                    "ci_still_running",
                    "need_rebase",
                    "discussions_not_resolved",
                    "not_approved",
                    "requested_changes",
                    "draft_status",
                    "jira_association_missing",
                    "merge_request_blocked",
                    "merge_time",
                    "security_policy_pipeline_check",
                    "security_policy_violations",
                    "status_checks_must_pass",
                    "locked_paths",
                    "locked_lfs_files",
                    "title_regex",
                ],
            )?;
            self.selected_pipeline_checks(repo, &mr, head_sha, base_sha)
        });
        MergeChecks { runs, conflict }
    }

    fn merge_request_files(&self, repo: &Repo, number: u64) -> Result<Vec<String>, Error> {
        let resp = self.cache.get(
            &self.client,
            &format!("{}/merge_requests/{number}/changes", project(repo)),
        )?;
        if resp.get("overflow").and_then(Value::as_bool) == Some(true) {
            return Err(Error::Bad(
                "merge request changes truncated by GitLab (overflow=true)".to_owned(),
            ));
        }
        let changes = resp
            .get("changes")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Error::Bad("GitLab merge request changes array unavailable".to_owned())
            })?;
        let mut files = Vec::new();
        for item in changes {
            if let Some(p) = item.get("new_path").and_then(Value::as_str) {
                files.push(p.to_owned());
            }
            if let Some(old) = item.get("old_path").and_then(Value::as_str)
                && !files.iter().any(|f| f == old)
            {
                files.push(old.to_owned());
            }
        }
        Ok(files)
    }

    fn branch_revision(&self, repo: &Repo, branch: &str) -> Result<Option<Revision>, Error> {
        let encoded = path_segments(branch).replace('/', "%2F");
        let branch_val = match self.client.call(
            "GET",
            &format!("{}/repository/branches/{encoded}", project(repo)),
            None,
        ) {
            Ok(val) => val,
            Err(Error::NotFound(_)) => return Ok(None),
            Err(err) => return Err(err),
        };
        let sha = required_text(&branch_val, "/commit/id")?;
        require_commit_sha(sha)?;
        let entries = self.tree(repo, sha, false)?;
        Ok(Some(Revision {
            sha: sha.to_owned(),
            tree: root_tree_id(sha.len(), entries)?,
        }))
    }

    fn compare_for_merge(
        &self,
        repo: &Repo,
        base_sha: &str,
        head_sha: &str,
    ) -> Result<MergeFiles, Error> {
        require_commit_sha(base_sha)?;
        require_commit_sha(head_sha)?;
        let prefix = project(repo);
        let merge_base = self.client.call(
            "GET",
            &format!("{prefix}/repository/merge_base?refs%5B%5D={base_sha}&refs%5B%5D={head_sha}"),
            None,
        )?;
        let merge_base = required_text(&merge_base, "/id")?;
        require_commit_sha(merge_base)?;
        let paths = if merge_base == head_sha {
            Some(Vec::new())
        } else {
            // The compare API's diff limits do not apply to paginated Git tree entries.
            self.tree(repo, merge_base, true)
                .and_then(|before| {
                    self.tree(repo, head_sha, true)
                        .map(|after| changed_tree_paths(before, after))
                })
                .ok()
        };
        Ok(MergeFiles {
            paths,
            up_to_date: merge_base == base_sha,
        })
    }
}

impl Gitlab {
    fn merge_candidate(&self, request_path: &str, head_sha: &str) -> Result<Value, Error> {
        let mr = self.client.call("GET", request_path, None)?;
        if mr.get("sha").and_then(Value::as_str) != Some(head_sha) {
            return Err(Error::Conflict(
                "GitLab merge request head changed".to_owned(),
            ));
        }
        Ok(mr)
    }

    fn read_contents(
        &self,
        repo: &Repo,
        file: &str,
        git_ref: &str,
    ) -> Result<Option<String>, Error> {
        let encoded = path_segments(file).replace('/', "%2F");
        match self.client.call(
            "GET",
            &format!("{}/repository/files/{encoded}?ref={git_ref}", project(repo)),
            None,
        ) {
            Ok(answer) => {
                if git_ref != "HEAD"
                    && !required_text(&answer, "/commit_id")?.eq_ignore_ascii_case(git_ref)
                {
                    return Err(Error::Bad(
                        "GitLab file lookup returned a different commit".to_owned(),
                    ));
                }
                jidoka_forge::file_of(&answer, file)
            }
            Err(Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn find_request(
        &self,
        repo: &Repo,
        head_branch: &str,
        mut lookup: MergeRequestLookup<'_>,
    ) -> Result<Option<MergeRequest>, Error> {
        let branch = path_segments(head_branch).replace('/', "%2F");
        let state = if lookup.includes_history() {
            "all"
        } else {
            "opened"
        };
        let query = format!(
            "{}/merge_requests?scope=all&state={state}&source_branch={branch}",
            project(repo)
        );
        self.visit_pages(&query, |item| {
            if required_text(item, "/source_branch")? != head_branch {
                return Ok(());
            }
            let target = item
                .get("target_project_id")
                .and_then(Value::as_u64)
                .filter(|id| *id > 0)
                .ok_or_else(|| {
                    Error::Bad("GitLab merge request lacks a target Project id".to_owned())
                })?;
            match item.get("source_project_id") {
                Some(Value::Null) => {}
                Some(id) if id.is_u64() => {
                    if id.as_u64() == Some(target) {
                        lookup.consider(mr_of(item)?);
                    }
                }
                _ => {
                    return Err(Error::Bad(
                        "GitLab merge request lacks a source Project id".to_owned(),
                    ));
                }
            }
            Ok(())
        })?;
        lookup.finish()
    }

    fn requires_signed_commits(&self, repo: &Repo) -> Result<bool, Error> {
        let rules = match self.client.call("GET", &format!("{}/push_rule", project(repo)), None) {
            Ok(value) => value,
            Err(Error::NotFound(_)) => return Err(Error::Bad(
                "GitLab Project push rules are not visible; the Push Rules API requires a supported tier and Access"
                    .to_owned(),
            )),
            Err(error) => return Err(error),
        };
        // GitLab returns a successful null for an unconfigured Project, not a 404.
        if rules.is_null() || rules.as_str() == Some("null") {
            return Ok(false);
        }
        match rules.get("reject_unsigned_commits") {
            Some(Value::Null) => Ok(false),
            Some(Value::Bool(required)) => Ok(*required),
            _ => Err(Error::Bad(
                "GitLab reject_unsigned_commits rule is not visible".to_owned(),
            )),
        }
    }

    fn visit_pages(
        &self,
        query: &str,
        mut visit: impl FnMut(&Value) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let separator = if query.ends_with('?') { "" } else { "&" };
        for page in 1..=jidoka_forge::MAX_PAGES {
            let listing = self.client.call(
                "GET",
                &format!("{query}{separator}per_page={PAGE}&page={page}"),
                None,
            )?;
            let items = json_array(&listing, "paged GitLab listing")?;
            for item in items {
                visit(item)?;
            }
            if items.is_empty() {
                return Ok(());
            }
        }
        Err(Error::Bad(format!(
            "GitLab listing exceeds page limit: {query}"
        )))
    }

    fn tree(&self, repo: &Repo, sha: &str, recursive: bool) -> Result<TreeFiles, Error> {
        let mut entries = TreeFiles::new();
        let query = format!(
            "{}/repository/tree?ref={sha}&recursive={recursive}",
            project(repo)
        );
        self.visit_pages(&query, |item| {
            let mode = item.get("mode").and_then(Value::as_str);
            let entry_type = item.get("type").and_then(Value::as_str);
            let mode = match (mode, entry_type) {
                (Some("040000"), Some("tree")) if recursive => return Ok(()),
                (Some(mode @ "040000"), Some("tree"))
                | (Some(mode @ ("100644" | "100755" | "120000")), Some("blob"))
                | (Some(mode @ "160000"), Some("commit")) => mode,
                _ => {
                    return Err(Error::Bad(
                        "GitLab repository tree entry has invalid mode or type".to_owned(),
                    ));
                }
            };
            let path = required_text(item, "/path")?;
            if path.contains(['\0', '\u{fffd}']) || (!recursive && path.contains('/')) {
                return Err(Error::Bad(
                    "GitLab tree path is not a lossless Git path".to_owned(),
                ));
            }
            let id = required_text(item, "/id")?;
            require_commit_sha(id)?;
            if entries
                .insert(path.to_owned(), (id.to_owned(), mode.to_owned()))
                .is_some()
            {
                return Err(Error::Bad("duplicate GitLab tree entry".to_owned()));
            }
            Ok(())
        })?;
        Ok(entries)
    }

    fn selected_pipeline_checks(
        &self,
        repo: &Repo,
        mr: &Value,
        head_sha: &str,
        base_sha: &str,
    ) -> Result<Vec<CheckRun>, Error> {
        let Some(pipeline) = mr.get("head_pipeline").filter(|p| !p.is_null()) else {
            return Ok(Vec::new());
        };
        let sha = required_text(pipeline, "/sha")?;
        if sha != head_sha && !self.is_merged_result(repo, sha, base_sha, head_sha)? {
            return Ok(Vec::new());
        }
        Ok(vec![CheckRun {
            name: "pipeline".to_owned(),
            conclusion: gitlab_conclusion(required_text(pipeline, "/status")?),
            completed_at_ms: 0,
        }])
    }

    fn is_merged_result(
        &self,
        repo: &Repo,
        sha: &str,
        base_sha: &str,
        head_sha: &str,
    ) -> Result<bool, Error> {
        require_commit_sha(sha)?;
        let commit = match self.client.call(
            "GET",
            &format!("{}/repository/commits/{sha}", project(repo)),
            None,
        ) {
            Ok(commit) => commit,
            Err(Error::NotFound(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        let id = required_text(&commit, "/id")?;
        require_commit_sha(id)?;
        if id != sha {
            return Ok(false);
        }
        let parents = required_array(&commit, "/parent_ids")?;
        for parent in parents {
            require_commit_sha(parent.as_str().unwrap_or_default())?;
        }
        // GitLab's merged result puts the target first and the source second.
        Ok(matches!(parents, [base, head]
            if base.as_str() == Some(base_sha) && head.as_str() == Some(head_sha)))
    }

    fn confirm_merged_source(&self, repo: &Repo, mr: &Value) -> Result<Option<String>, Error> {
        if mr.get("state").and_then(Value::as_str) != Some("merged")
            || mr
                .get("squash_commit_sha")
                .is_some_and(|sha| !sha.is_null())
        {
            return Ok(None);
        }
        let Some(result) = mr.get("merge_commit_sha").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Some(head) = mr.pointer("/diff_refs/head_sha").and_then(Value::as_str) else {
            return Ok(None);
        };
        require_commit_sha(result)?;
        let commit = self.client.call(
            "GET",
            &format!("{}/repository/commits/{result}", project(repo)),
            None,
        )?;
        let parents = required_array(&commit, "/parent_ids")?;
        // The diff version alone is not proof of what landed. Corroborate it with the Git object.
        Ok(match parents {
            [_, source] if result != head && source.as_str() == Some(head) => Some(head.to_owned()),
            _ => None,
        })
    }
}

fn root_tree_id(sha_len: usize, entries: TreeFiles) -> Result<String, Error> {
    // GitLab's documented, immutable ls-tree equivalent exposes the inputs
    // to the root tree object, but not its ID. Git sorts directories as name/.
    let mut entries: Vec<_> = entries.into_iter().collect();
    entries.sort_unstable_by(|(left, (_, left_mode)), (right, (_, right_mode))| {
        let sort_name = |mode: &str| if mode == "040000" { b'/' } else { 0 };
        left.bytes()
            .chain([sort_name(left_mode)])
            .cmp(right.bytes().chain([sort_name(right_mode)]))
    });
    let mut body = Vec::new();
    for (name, (id, mode)) in entries {
        if id.len() != sha_len {
            return Err(Error::Bad(
                "GitLab commit and tree entry use different object formats".to_owned(),
            ));
        }
        body.extend_from_slice(mode.trim_start_matches('0').as_bytes());
        body.push(b' ');
        body.extend_from_slice(name.as_bytes());
        body.push(0);
        for offset in (0..id.len()).step_by(2) {
            let byte = id
                .get(offset..offset + 2)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .ok_or_else(|| Error::Bad("GitLab tree entry is not a Git object id".to_owned()))?;
            body.push(byte);
        }
    }
    let header = format!("tree {}\0", body.len());
    if sha_len == 40 {
        let mut sha = sha1_smol::Sha1::from(header);
        sha.update(&body);
        Ok(sha.digest().to_string())
    } else {
        let mut sha = sha2::Sha256::new();
        sha.update(header);
        sha.update(body);
        Ok(hex::encode(sha.finalize()))
    }
}

fn discussion_notes<'a>(
    item: &'a Value,
    note_ids: &mut BTreeSet<u64>,
) -> Result<(Vec<&'a Value>, bool), Error> {
    let notes = required_array(item, "/notes")?;
    if notes.is_empty() {
        return Err(Error::Bad("GitLab discussion has no notes".to_owned()));
    }
    let mut user_notes = Vec::new();
    let mut has_private_notes = false;
    for note in notes {
        if !note_ids.insert(note_id(note)?) {
            return Err(Error::Bad("duplicate GitLab note id".to_owned()));
        }
        match note.get("system").and_then(Value::as_bool) {
            Some(true) => continue,
            Some(false) => {}
            None => return Err(Error::Bad("GitLab note type unavailable".to_owned())),
        }
        if private_note(note)? {
            has_private_notes = true;
        } else {
            user_notes.push(note);
        }
    }
    Ok((user_notes, has_private_notes))
}

fn discussion_of(
    item: &Value,
    source: &str,
    note_ids: &mut BTreeSet<u64>,
) -> Result<Option<InputThread>, Error> {
    let native_id = required_text(item, "/id")?;
    let (user_notes, has_private_notes) = discussion_notes(item, note_ids)?;
    let Some(first) = user_notes.first() else {
        return Ok(None);
    };
    let source = match first.get("type") {
        Some(Value::String(kind)) if matches!(kind.as_str(), "DiffNote" | "LegacyDiffNote") => {
            "code"
        }
        Some(Value::Null | Value::String(_)) => source,
        _ => return Err(Error::Bad("GitLab note kind unavailable".to_owned())),
    };
    let resolved = discussion_resolved(item, &user_notes)?;
    let resolution = if resolved && !has_private_notes {
        discussion_resolution(&user_notes)
    } else {
        None
    };
    let mut thread = InputThread {
        source: format!("{source}:{native_id}"),
        id: thread_id(native_id),
        comments: Vec::with_capacity(user_notes.len()),
        author_ids: BTreeMap::new(),
        resolved,
        resolver_id: resolution.map(|(actor, _)| actor.to_string()),
        resolved_through: resolution.map(|(_, through)| through),
    };
    for note in user_notes {
        let comment = Comment {
            id: note_id(note)?,
            author: required_text(note, "/author/username")?.to_owned(),
            body: required_text(note, "/body")?.to_owned(),
        };
        record_input_author(
            &mut thread.author_ids,
            comment.id,
            note.pointer("/author/id").and_then(Value::as_u64),
            resolution.is_some(),
        )?;
        thread.comments.push(comment);
    }
    Ok(Some(thread))
}

fn note_id(note: &Value) -> Result<u64, Error> {
    note.get("id")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or_else(|| Error::Bad("GitLab note without an id".to_owned()))
}

fn private_note(note: &Value) -> Result<bool, Error> {
    let flags = (note.get("internal"), note.get("confidential"));
    match flags {
        (Some(Value::Bool(true)), _) | (_, Some(Value::Bool(true))) => Ok(true),
        (Some(Value::Bool(false)), None | Some(Value::Bool(false)))
        | (None, Some(Value::Bool(false))) => Ok(false),
        _ => Err(Error::Bad("GitLab note visibility unavailable".to_owned())),
    }
}

fn discussion_resolution(notes: &[&Value]) -> Option<(u64, u64)> {
    let (first, replies) = notes.split_first()?;
    let resolution = note_resolution(first)?;
    // GitLab applies one timestamp in a thread resolution. Replies to a resolved
    // thread are auto-resolved at creation by their authors, who may be that same user.
    if replies
        .iter()
        .any(|note| note_resolution(note) != Some(resolution))
    {
        return None;
    }
    let through = notes.last()?.get("id")?.as_u64()?;
    Some((resolution.0, through))
}

fn note_resolution(note: &Value) -> Option<(u64, OffsetDateTime)> {
    fn timestamp(note: &Value, field: &str) -> Option<OffsetDateTime> {
        let text = note.get(field)?.as_str()?;
        // GitLab emits ISO dates; the RFC parser also accepts arbitrary separators.
        if text.as_bytes().get(10) != Some(&b'T') || text.ends_with("-00:00") {
            return None;
        }
        OffsetDateTime::parse(text, &Rfc3339).ok()
    }

    if note.get("resolvable").and_then(Value::as_bool) != Some(true)
        || note.get("resolved").and_then(Value::as_bool) != Some(true)
    {
        return None;
    }
    let actor = note
        .pointer("/resolved_by/id")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)?;
    let at = timestamp(note, "resolved_at")?;
    let created = timestamp(note, "created_at")?;
    let updated = timestamp(note, "updated_at")?;
    (created < at && created <= updated && updated <= at).then_some((actor, at))
}

fn discussion_resolved(item: &Value, notes: &[&Value]) -> Result<bool, Error> {
    match item.get("resolvable") {
        Some(Value::Bool(true)) => item
            .get("resolved")
            .and_then(Value::as_bool)
            .ok_or_else(|| Error::Bad("GitLab discussion resolution unavailable".to_owned())),
        Some(Value::Bool(false)) => Ok(false),
        Some(_) => Err(Error::Bad(
            "GitLab discussion resolution unavailable".to_owned(),
        )),
        None => {
            // Older GitLab releases report resolution on the notes only.
            let mut can_resolve = false;
            for note in notes {
                match (
                    note.get("resolvable").and_then(Value::as_bool),
                    note.get("resolved").and_then(Value::as_bool),
                ) {
                    (Some(true), Some(true)) => can_resolve = true,
                    (Some(true), Some(false)) => return Ok(false),
                    (Some(false), _) => {}
                    _ => return Err(Error::Bad("GitLab note resolution unavailable".to_owned())),
                }
            }
            Ok(can_resolve)
        }
    }
}

fn require_merge_status(status: &str, allowed: &[&str]) -> Result<(), Error> {
    if !allowed.contains(&status) {
        return Err(Error::Bad(format!(
            "GitLab merge request is blocked: {status}"
        )));
    }
    Ok(())
}

fn mr_of(value: &Value) -> Result<MergeRequest, Error> {
    let bad = |what: &str| Error::Bad(format!("GitLab merge request without {what}"));
    let number = value
        .get("iid")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad("an iid"))?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("a title"))?
        .to_owned();
    let body = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let head_branch = value
        .get("source_branch")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("source_branch"))?
        .to_owned();
    let base_branch = value
        .get("target_branch")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("target_branch"))?
        .to_owned();
    let head_sha = value
        .get("sha")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("sha"))?
        .to_owned();
    let draft = value
        .get("draft")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| title.starts_with("Draft:") || title.starts_with("WIP:"));
    let state = match value.get("state").and_then(Value::as_str) {
        Some("opened") => MergeRequestState::Open,
        Some("merged") => MergeRequestState::Merged,
        _ => MergeRequestState::Closed,
    };
    Ok(MergeRequest {
        number,
        title,
        body,
        head_branch,
        base_branch,
        head_sha,
        draft,
        state,
    })
}

fn comment_of(value: &Value) -> Result<Comment, Error> {
    let bad = |what: &str| Error::Bad(format!("GitLab note without {what}"));
    Ok(Comment {
        id: value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad("an id"))?,
        author: value
            .pointer("/author/username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        body: value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })
}

fn gitlab_status_of(value: &Value, idx: usize) -> Result<CheckRun, Error> {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Bad("GitLab commit status without name".to_owned()))?
        .to_owned();
    let conclusion = gitlab_conclusion(required_text(value, "/status")?);
    let completed_at_ms = value
        .get("id")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| i64::try_from(idx).unwrap_or(0));
    Ok(CheckRun {
        name,
        conclusion,
        completed_at_ms,
    })
}

fn gitlab_conclusion(status: &str) -> CheckConclusion {
    match status {
        "success" => CheckConclusion::Pass,
        "failed" | "failure" | "canceled" => CheckConclusion::Fail,
        "skipped" => CheckConclusion::Skipped,
        "manual" => CheckConclusion::ActionRequired,
        _ => CheckConclusion::Pending,
    }
}
