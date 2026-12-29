use std::collections::{BTreeMap, BTreeSet};

use jidoka_forge::http::{Client, ConditionalCache, DeployKeyApi, DeployKeys};
use jidoka_forge::{
    CheckConclusion, CheckRun, Comment, Error, Forge, InputThread, Issue, MergeFiles, MergeMethod,
    MergeRequest, MergeRequestLookup, MergeRequestState, Repo, RepoRules, Revision, TreeFiles,
    changed_tree_paths, json_array, map_merge_conflict, path_segments, record_input_author,
    require_commit_sha, required_array, required_text, strip_draft_prefix,
};
use serde_json::{Value, json};

const PAGE: usize = 50;

/// A Forgejo or Gitea at `base`, reached with a token.
pub struct Forgejo {
    client: Client,
    cache: ConditionalCache,
}

impl Forgejo {
    /// The instance at `base` (`https://forge.example.com`), used with `token`.
    #[must_use]
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            client: Client::new(
                &format!("{}/api/v1", base.trim_end_matches('/')),
                ("Authorization", format!("token {token}")),
            ),
            cache: ConditionalCache::default(),
        }
    }
}

fn path(repo: &Repo) -> String {
    format!("/repos/{}/{}", repo.owner, repo.name)
}

fn issue_of(value: &Value) -> Result<Issue, Error> {
    let bad = |what: &str| Error::Bad(format!("Forgejo issue without {what}"));
    Ok(Issue {
        number: value
            .get("number")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad("a number"))?,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("a title"))?
            .to_owned(),
        body: value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        labels: value
            .get("labels")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |labels| {
                labels
                    .iter()
                    .filter_map(|label| {
                        label.get("name").and_then(Value::as_str).map(str::to_owned)
                    })
                    .collect()
            }),
        open: value.get("state").and_then(Value::as_str) == Some("open"),
    })
}

impl Forge for Forgejo {
    fn find_deploy_key(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<Option<u64>, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Forgejo)?.find(title, public_key)
    }

    fn find_deploy_key_for_revocation(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<Option<u64>, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Forgejo)?
            .find_for_revocation(title, public_key)
    }

    fn register_deploy_key(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<u64, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Forgejo)?.register(title, public_key)
    }

    fn revoke_deploy_key(&self, repo: &Repo, id: u64) -> Result<(), Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Forgejo)?.revoke(id)
    }

    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        let mut issues = Vec::new();
        for page in 1.. {
            if page > jidoka_forge::MAX_PAGES {
                return Err(Error::Bad(format!(
                    "more than {} pages",
                    jidoka_forge::MAX_PAGES
                )));
            }
            let listing = self.cache.get(
                &self.client,
                &format!(
                    "{}/issues?state=open&type=issues&limit={PAGE}&page={page}",
                    path(repo)
                ),
            )?;
            let items = listing
                .as_array()
                .ok_or_else(|| Error::Bad(format!("a list of issues was expected: {listing}")))?;
            for item in items
                .iter()
                .filter(|item| item.get("pull_request").is_none_or(Value::is_null))
            {
                issues.push(issue_of(item)?);
            }
            if items.is_empty() {
                break;
            }
        }
        Ok(issues)
    }

    fn issue(&self, repo: &Repo, number: u64) -> Result<Issue, Error> {
        let value = self
            .client
            .call("GET", &format!("{}/issues/{number}", path(repo)), None)?;
        if value.get("pull_request").is_some_and(|pr| !pr.is_null()) {
            return Err(Error::NotFound(format!(
                "issue #{number} is a pull request"
            )));
        }
        issue_of(&value)
    }

    fn create_issue(&self, repo: &Repo, title: &str, body: &str) -> Result<Issue, Error> {
        let created = self.client.call(
            "POST",
            &format!("{}/issues", path(repo)),
            Some(&json!({"title": title, "body": body})),
        )?;
        issue_of(&created)
    }

    fn comment(&self, repo: &Repo, number: u64, body: &str) -> Result<(), Error> {
        self.client
            .call(
                "POST",
                &format!("{}/issues/{number}/comments", path(repo)),
                Some(&json!({"body": body})),
            )
            .map(drop)
    }

    fn set_labels(&self, repo: &Repo, number: u64, labels: &[String]) -> Result<(), Error> {
        // Forgejo and Gitea drop a label name that the repository does not have, without an error: make it have them first.
        let mut known = BTreeSet::new();
        for page in 1.. {
            if page > jidoka_forge::MAX_PAGES {
                return Err(Error::Bad(format!(
                    "more than {} pages",
                    jidoka_forge::MAX_PAGES
                )));
            }
            let listing = self.client.call(
                "GET",
                &format!("{}/labels?limit={PAGE}&page={page}", path(repo)),
                None,
            )?;
            let items = listing
                .as_array()
                .ok_or_else(|| Error::Bad(format!("a list of labels was expected: {listing}")))?;
            known.extend(
                items.iter().filter_map(|label| {
                    label.get("name").and_then(Value::as_str).map(str::to_owned)
                }),
            );
            if items.is_empty() {
                break;
            }
        }
        for label in labels.iter().filter(|label| !known.contains(*label)) {
            self.client.call(
                "POST",
                &format!("{}/labels", path(repo)),
                Some(&json!({"name": label, "color": "#ededed"})),
            )?;
        }
        self.client
            .call(
                "PUT",
                &format!("{}/issues/{number}/labels", path(repo)),
                Some(&json!({"labels": labels})),
            )
            .map(drop)
    }

    fn close(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        self.client
            .call(
                "PATCH",
                &format!("{}/issues/{number}", path(repo)),
                Some(&json!({"state": "closed"})),
            )
            .map(drop)
    }

    fn read_file(&self, repo: &Repo, file: &str) -> Result<Option<String>, Error> {
        self.read_contents(repo, file, "")
    }

    fn read_file_at(&self, repo: &Repo, commit: &str, file: &str) -> Result<Option<String>, Error> {
        require_commit_sha(commit)?;
        self.read_contents(repo, file, &format!("?ref={commit}"))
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
        let pr_title = if draft && !title.starts_with("WIP:") && !title.starts_with("Draft:") {
            format!("WIP: {title}")
        } else {
            title.to_owned()
        };
        let created = self
            .client
            .call(
                "POST",
                &format!("{}/pulls", path(repo)),
                Some(&json!({
                    "title": pr_title,
                    "body": body,
                    "head": head_branch,
                    "base": base_branch,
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
        let value = self
            .client
            .call("GET", &format!("{}/pulls/{number}", path(repo)), None)?;
        mr_of(&value)
    }

    fn merged_source_head(&self, repo: &Repo, number: u64) -> Result<Option<String>, Error> {
        let prefix = path(repo);
        let pr = self
            .client
            .call("GET", &format!("{prefix}/pulls/{number}"), None)?;
        if pr.get("merged").and_then(Value::as_bool) != Some(true) {
            return Ok(None);
        }
        let Some(result) = pr.get("merge_commit_sha").and_then(Value::as_str) else {
            return Ok(None);
        };
        require_commit_sha(result)?;
        let commit = self.git_commit(&prefix, result)?;
        let parents = required_array(&commit, "/parents")?;
        let [_, second] = parents else {
            return Ok(None);
        };
        let ref_name = path_segments(&format!("refs/pull/{number}/head")).replace('/', "%2F");
        let pull_ref = self.git_commit(&prefix, &ref_name)?;
        let source = required_text(&pull_ref, "/sha")?;
        Ok(
            (result != source && required_text(second, "/sha")? == source)
                .then(|| source.to_owned()),
        )
    }

    fn mark_ready(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        let mr = self.merge_request(repo, number)?;
        let title = strip_draft_prefix(&mr.title).to_owned();
        self.client
            .call(
                "PATCH",
                &format!("{}/pulls/{number}", path(repo)),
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
        if expected_head_sha.is_empty() {
            return Err(Error::Conflict(
                "merge requires an expected source head".to_owned(),
            ));
        }
        let do_style = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
            MergeMethod::FastForward => "fast-forward-only",
        };
        let endpoint = format!("{}/pulls/{number}/merge", path(repo));
        let (status, answer) = self
            .client
            .call_allowing_status(
                "POST",
                &endpoint,
                &json!({
                    "Do": do_style,
                    "head_commit_id": expected_head_sha,
                    "merge_when_checks_succeed": false,
                }),
                405,
            )
            .map_err(map_merge_conflict)?;
        if status == 405 {
            if answer.get("message").and_then(Value::as_str) == Some("Please try again later") {
                return Err(Error::Pending(format!(
                    "merge request #{number} is still checking mergeability"
                )));
            }
            return Err(map_merge_conflict(jidoka_forge::from_status(
                status, &endpoint,
            )));
        }
        if matches!(status, 200 | 204) {
            Ok(())
        } else {
            Err(Error::Bad(format!(
                "Forgejo has not confirmed the merge: HTTP {status}"
            )))
        }
    }

    fn list_comments(&self, repo: &Repo, number: u64) -> Result<Vec<Comment>, Error> {
        let listing = self.client.call(
            "GET",
            &format!("{}/issues/{number}/comments", path(repo)),
            None,
        )?;
        let items = listing
            .as_array()
            .ok_or_else(|| Error::Bad(format!("a list of comments was expected: {listing}")))?;
        items
            .iter()
            .map(|item| {
                let body = item.get("body").and_then(Value::as_str).unwrap_or_default();
                comment_of(item, body)
            })
            .collect()
    }

    fn input_threads(
        &self,
        repo: &Repo,
        issue: u64,
        mr: Option<u64>,
    ) -> Result<Vec<InputThread>, Error> {
        let prefix = path(repo);
        let mut threads = Vec::new();
        for (number, source) in
            std::iter::once((issue, "issue")).chain(mr.map(|number| (number, "merge_request")))
        {
            self.visit_pages(&format!("{prefix}/issues/{number}/comments?"), |item| {
                threads.push(single_comment_thread(source, item, input_body(item)?)?);
                Ok(())
            })?;
        }
        let Some(mr) = mr else {
            return Ok(threads);
        };
        self.visit_pages(&format!("{prefix}/pulls/{mr}/reviews?"), |review| {
            match review.get("state").and_then(Value::as_str) {
                // A request to review can appear in the list without a review having been made.
                Some("PENDING" | "REQUEST_REVIEW") => return Ok(()),
                Some("APPROVED" | "REQUEST_CHANGES" | "COMMENT") => {}
                _ => {
                    return Err(Error::Bad(
                        "Forgejo review publication unavailable".to_owned(),
                    ));
                }
            }
            let body = input_body(review)?;
            if !body.trim().is_empty() {
                threads.push(single_comment_thread("merge_request:review", review, body)?);
            }
            let id = review
                .get("id")
                .and_then(Value::as_u64)
                .ok_or_else(|| Error::Bad("Forgejo review id unavailable".to_owned()))?;
            self.code_threads(&prefix, mr, id, &mut threads)
        })?;
        Ok(threads)
    }

    fn update_comment(
        &self,
        repo: &Repo,
        _number: u64,
        comment_id: u64,
        body: &str,
    ) -> Result<(), Error> {
        self.client
            .call(
                "PATCH",
                &format!("{}/issues/comments/{comment_id}", path(repo)),
                Some(&json!({"body": body})),
            )
            .map(drop)
    }

    fn default_branch(&self, repo: &Repo) -> Result<String, Error> {
        let info = self.client.call("GET", &path(repo), None)?;
        Ok(required_text(&info, "/default_branch")?.to_owned())
    }

    fn repo_rules(&self, repo: &Repo) -> Result<RepoRules, Error> {
        let info = self.client.call("GET", &path(repo), None)?;
        let default_branch = required_text(&info, "/default_branch")?.to_owned();
        let mut allowed = Vec::new();
        if info
            .get("allow_merge_commits")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            allowed.push(MergeMethod::Merge);
        }
        if info
            .get("allow_squash_merge")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            allowed.push(MergeMethod::Squash);
        }
        if info
            .get("allow_rebase")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            allowed.push(MergeMethod::Rebase);
        }
        if info
            .get("allow_fast_forward_only_merge")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            allowed.push(MergeMethod::FastForward);
        }
        let mut rules = RepoRules {
            default_branch,
            allowed_merge_methods: allowed,
            required_checks: Vec::new(),
            require_up_to_date: false,
            require_signed_commits: false,
        };
        self.branch_protection(repo, &mut rules)?;
        Ok(rules)
    }

    fn check_runs(&self, repo: &Repo, head_sha: &str) -> Result<Vec<CheckRun>, Error> {
        let mut checks = Vec::new();
        let query = format!("{}/commits/{head_sha}/statuses?", path(repo));
        self.visit_pages(&query, |item| {
            checks.push(forgejo_status_of(item, checks.len())?);
            Ok(())
        })?;
        Ok(checks)
    }

    fn merge_request_files(&self, repo: &Repo, number: u64) -> Result<Vec<String>, Error> {
        let mut files = Vec::new();
        for page in 1.. {
            if page > jidoka_forge::MAX_PAGES {
                return Err(Error::Bad(format!(
                    "more than {} pull-request file pages",
                    jidoka_forge::MAX_PAGES
                )));
            }
            let resp = self.cache.get(
                &self.client,
                &format!(
                    "{}/pulls/{number}/files?limit={PAGE}&page={page}",
                    path(repo)
                ),
            )?;
            let items = jidoka_forge::json_array(&resp, "pull request files")?;
            for item in items {
                if let Some(name) = item.get("filename").and_then(Value::as_str) {
                    files.push(name.to_owned());
                }
                if let Some(prev) = item.get("previous_filename").and_then(Value::as_str)
                    && !files.iter().any(|f| f == prev)
                {
                    files.push(prev.to_owned());
                }
            }
            if items.len() < PAGE {
                break;
            }
        }
        Ok(files)
    }

    fn branch_revision(&self, repo: &Repo, branch: &str) -> Result<Option<Revision>, Error> {
        let encoded = path_segments(branch).replace('/', "%2F");
        let branch_val =
            match self
                .client
                .call("GET", &format!("{}/branches/{encoded}", path(repo)), None)
            {
                Ok(val) => val,
                Err(Error::NotFound(_)) => return Ok(None),
                Err(err) => return Err(err),
            };
        let sha = required_text(&branch_val, "/commit/id")?;
        require_commit_sha(sha)?;
        // Forgejo's commit.tree.sha can report the commit ID, not the tree ID.
        // Query the peeled tree object, so the response SHA identifies the tree itself.
        let tree = self.tree_page(repo, sha, false, 1, 1)?;
        let root = required_text(&tree, "/sha")?;
        require_commit_sha(root)?;
        if root == sha {
            return Err(Error::Bad(
                "Forgejo did not return the peeled tree ID".to_owned(),
            ));
        }
        Ok(Some(Revision {
            sha: sha.to_owned(),
            tree: root.to_owned(),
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
        if base_sha == head_sha {
            self.tree_page(repo, head_sha, false, 1, 1)?;
            return Ok(MergeFiles {
                paths: Some(Vec::new()),
                up_to_date: true,
            });
        }
        let Some(merge_base) = self.merge_base(repo, base_sha, head_sha)? else {
            // No commits are unique to the candidate side: the candidate is an ancestor.
            return Ok(MergeFiles {
                paths: Some(Vec::new()),
                up_to_date: false,
            });
        };
        let paths = self
            .tree_files(repo, &merge_base)
            .and_then(|base| {
                self.tree_files(repo, head_sha)
                    .map(|head| changed_tree_paths(base, head))
            })
            .ok();
        Ok(MergeFiles {
            paths,
            up_to_date: merge_base == base_sha,
        })
    }
}

impl Forgejo {
    fn read_contents(&self, repo: &Repo, file: &str, query: &str) -> Result<Option<String>, Error> {
        match self.client.call(
            "GET",
            &format!("{}/contents/{}{query}", path(repo), path_segments(file)),
            None,
        ) {
            Ok(answer) => jidoka_forge::file_of(&answer, file),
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
            "open"
        };
        let query = format!("{}/pulls?state={state}&head={branch}", path(repo));
        self.visit_pages(&query, |item| {
            if source_branch(item)? != head_branch {
                return Ok(());
            }
            let repo_id = |pointer| {
                item.pointer(pointer)
                    .and_then(Value::as_i64)
                    .ok_or_else(|| Error::Bad(format!("Forgejo pull request lacks {pointer}")))
            };
            let target = repo_id("/base/repo_id")?;
            if target <= 0 {
                return Err(Error::Bad(
                    "Forgejo target repository id is unavailable".to_owned(),
                ));
            }
            if repo_id("/head/repo_id")? == target {
                lookup.consider(mr_of(item)?);
            }
            Ok(())
        })?;
        lookup.finish()
    }

    fn branch_protection(&self, repo: &Repo, rules: &mut RepoRules) -> Result<(), Error> {
        let prefix = path(repo);
        let branch = path_segments(&rules.default_branch);
        let info = self
            .client
            .call("GET", &format!("{prefix}/branches/{branch}"), None)?;
        if !protection_flag(&info, "protected")? {
            return Ok(());
        }
        // The effective rule can be a glob, not the name of the branch.
        let name = required_text(&info, "/effective_branch_protection_name")?;
        let encoded = path_segments(name).replace('/', "%2F");
        let rule = self.client.call(
            "GET",
            &format!("{prefix}/branch_protections/{encoded}"),
            None,
        )?;
        check_supported_protection(&rule)?;
        rules.require_up_to_date = protection_flag(&rule, "block_on_outdated_branch")?;
        rules.require_signed_commits = protection_flag(&rule, "require_signed_commits")?;
        if rules.require_signed_commits {
            // The repository API does not expose whether this instance will sign the merge.
            rules.allowed_merge_methods.clear();
        }
        if protection_flag(&rule, "enable_status_check")? {
            for context in required_array(&rule, "/status_check_contexts")? {
                let name = context
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| {
                        Error::Bad(
                            "Forgejo required status check lacks its context name".to_owned(),
                        )
                    })?;
                if name.contains(['*', '?', '[', ']', '{', '}', '\\']) {
                    return Err(Error::Bad(
                        "Forgejo required status check globs are not supported".to_owned(),
                    ));
                }
                rules.required_checks.push(name.to_owned());
            }
        }
        Ok(())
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
                &format!("{query}{separator}limit={PAGE}&page={page}"),
                None,
            )?;
            let items = json_array(&listing, "paged Forgejo listing")?;
            for item in items {
                visit(item)?;
            }
            if items.is_empty() {
                return Ok(());
            }
        }
        Err(Error::Bad(format!(
            "Forgejo listing exceeds page limit: {query}"
        )))
    }

    fn code_threads(
        &self,
        prefix: &str,
        mr: u64,
        review: u64,
        out: &mut Vec<InputThread>,
    ) -> Result<(), Error> {
        let listing = self.client.call(
            "GET",
            &format!("{prefix}/pulls/{mr}/reviews/{review}/comments"),
            None,
        )?;
        let mut at_line = BTreeMap::<_, Vec<&Value>>::new();
        for item in json_array(&listing, "Forgejo review comments")? {
            let items = at_line.entry(review_location(item)?).or_default();
            if items.first().is_some_and(|first| {
                first.get("extra_lines_count") != item.get("extra_lines_count")
            }) {
                return Err(Error::Bad(
                    "Forgejo review comment ranges cannot be ordered reliably".to_owned(),
                ));
            }
            items.push(item);
        }
        // Forgejo emits each line's comments chronologically and resolves the first one.
        for items in at_line.into_values() {
            let Some(first) = items.first() else {
                continue;
            };
            let resolver_id = code_resolver(first)?;
            let resolved = resolver_id.is_some();
            let mut comments = Vec::with_capacity(items.len());
            let mut author_ids = BTreeMap::new();
            for item in items {
                let comment = comment_of(item, input_body(item)?)?;
                record_input_author(
                    &mut author_ids,
                    comment.id,
                    item.pointer("/user/id").and_then(Value::as_u64),
                    resolved,
                )?;
                comments.push(comment);
            }
            if let Some(root) = comments.first() {
                out.push(InputThread {
                    source: "code".to_owned(),
                    id: root.id,
                    comments,
                    author_ids,
                    resolved,
                    resolver_id,
                    // Forgejo stores the resolver on the root without the last covered comment.
                    resolved_through: None,
                });
            }
        }
        Ok(())
    }

    fn git_commit(&self, prefix: &str, revision: &str) -> Result<Value, Error> {
        self.client.call(
            "GET",
            &format!("{prefix}/git/commits/{revision}?files=false&verification=false"),
            None,
        )
    }

    fn tree_page(
        &self,
        repo: &Repo,
        commit: &str,
        recursive: bool,
        page: usize,
        size: usize,
    ) -> Result<Value, Error> {
        self.client.call(
            "GET",
            &format!("{}/git/trees/{commit}%5E%7Btree%7D?recursive={recursive}&page={page}&per_page={size}", path(repo)),
            None,
        )
    }

    fn tree_files(&self, repo: &Repo, commit: &str) -> Result<TreeFiles, Error> {
        let mut entries = TreeFiles::new();
        let mut expected = None;
        let mut consumed = 0;
        for page in 1..=jidoka_forge::MAX_PAGES {
            let tree = self.tree_page(repo, commit, true, page, 1000)?;
            let root = required_text(&tree, "/sha")?;
            require_commit_sha(root)?;
            let count = tree
                .get("total_count")
                .and_then(Value::as_u64)
                .ok_or_else(|| Error::Bad("Forgejo tree entry count unavailable".to_owned()))?;
            let (expected_root, expected_count) =
                expected.get_or_insert_with(|| (root.to_owned(), count));
            if root == commit
                || tree.get("page").and_then(Value::as_u64) != u64::try_from(page).ok()
                || expected_root.as_str() != root
                || *expected_count != count
            {
                return Err(Error::Bad(
                    "Forgejo tree pagination is not bound to one tree".to_owned(),
                ));
            }
            let items = required_array(&tree, "/tree")?;
            consumed +=
                u64::try_from(items.len()).map_err(|error| Error::Bad(error.to_string()))?;
            append_tree_files(&mut entries, items)?;
            if consumed == count {
                return Ok(entries);
            }
            if items.is_empty() || consumed > count {
                break;
            }
        }
        Err(Error::Bad("Forgejo tree listing is incomplete".to_owned()))
    }

    fn merge_base(&self, repo: &Repo, base: &str, head: &str) -> Result<Option<String>, Error> {
        let mut boundary = self.compare_boundary(repo, base, head)?;
        let Some(mut merge_base) = boundary.pop() else {
            if self.compare_boundary(repo, head, base)?.is_empty() {
                return Err(Error::Bad(
                    "Forgejo comparison cannot establish a common ancestor".to_owned(),
                ));
            }
            return Ok(None);
        };
        // All boundary parents are ancestors of the server's chosen merge base,
        // and one is that merge base. Keep the candidate unless the next dominates it.
        for candidate in boundary {
            if candidate == base {
                return Ok(Some(candidate));
            }
            if self
                .compare_boundary(repo, &candidate, &merge_base)?
                .is_empty()
            {
                merge_base = candidate;
            }
        }
        Ok(Some(merge_base))
    }

    fn compare_boundary(&self, repo: &Repo, base: &str, head: &str) -> Result<Vec<String>, Error> {
        // Forgejo's compare returns git log from its merge base to the head,
        // not an aggregate file diff. Explicit commit peeling prevents ref names
        // that look like object IDs from shadowing either immutable endpoint.
        let response = self.client.call(
            "GET",
            &format!("{}/compare/{base}%5E%7Bcommit%7D...{head}%5E%7Bcommit%7D?files=false&verification=false", path(repo)),
            None,
        )?;
        let commits = required_array(&response, "/commits")?;
        if response.get("total_commits").and_then(Value::as_u64)
            != u64::try_from(commits.len()).ok()
        {
            return Err(Error::Bad("Forgejo comparison is incomplete".to_owned()));
        }
        if commits.is_empty() {
            return Ok(Vec::new());
        }
        let mut inside = BTreeSet::new();
        for commit in commits {
            let sha = required_text(commit, "/sha")?;
            require_commit_sha(sha)?;
            if !inside.insert(sha) {
                return Err(Error::Bad("duplicate Forgejo comparison commit".to_owned()));
            }
        }
        if !inside.contains(head) {
            return Err(Error::Bad(
                "Forgejo comparison returned a different head".to_owned(),
            ));
        }
        boundary_parents(commits, &inside)
    }
}

fn boundary_parents(commits: &[Value], inside: &BTreeSet<&str>) -> Result<Vec<String>, Error> {
    let mut boundary = BTreeSet::new();
    for commit in commits {
        for parent in required_array(commit, "/parents")? {
            let parent = required_text(parent, "/sha")?;
            require_commit_sha(parent)?;
            if !inside.contains(parent) {
                boundary.insert(parent);
            }
        }
    }
    if boundary.is_empty() {
        return Err(Error::Bad(
            "Forgejo comparison has no merge base boundary".to_owned(),
        ));
    }
    Ok(boundary.into_iter().map(str::to_owned).collect())
}

fn append_tree_files(entries: &mut TreeFiles, items: &[Value]) -> Result<(), Error> {
    for item in items {
        let file = required_text(item, "/path")?;
        if file.contains(['\0', '\u{fffd}']) {
            return Err(Error::Bad(
                "Forgejo tree path is not a lossless Git path".to_owned(),
            ));
        }
        let mode = required_text(item, "/mode")?;
        if mode == "040000" {
            continue;
        }
        let id = required_text(item, "/sha")?;
        require_commit_sha(id)?;
        if entries
            .insert(file.to_owned(), (id.to_owned(), mode.to_owned()))
            .is_some()
        {
            return Err(Error::Bad("duplicate Forgejo tree entry".to_owned()));
        }
    }
    Ok(())
}

fn check_supported_protection(rule: &Value) -> Result<(), Error> {
    let approvals = rule
        .get("required_approvals")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            Error::Bad(
                "Forgejo branch protection field `required_approvals` is unavailable".to_owned(),
            )
        })?;
    if approvals != 0 {
        return Err(Error::Bad(
            "Forgejo branch protection `required_approvals` is not supported".to_owned(),
        ));
    }
    for flag in [
        "block_on_rejected_reviews",
        "block_on_official_review_requests",
        "enable_merge_whitelist",
    ] {
        if protection_flag(rule, flag)? {
            return Err(Error::Bad(format!(
                "Forgejo branch protection `{flag}` is not supported"
            )));
        }
    }
    let protected_files = rule
        .get("protected_file_patterns")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            Error::Bad(
                "Forgejo branch protection field `protected_file_patterns` is unavailable"
                    .to_owned(),
            )
        })?;
    if !protected_files.is_empty() {
        return Err(Error::Bad(
            "Forgejo branch protection `protected_file_patterns` is not supported".to_owned(),
        ));
    }
    Ok(())
}

fn protection_flag(value: &Value, flag: &str) -> Result<bool, Error> {
    value.get(flag).and_then(Value::as_bool).ok_or_else(|| {
        Error::Bad(format!(
            "Forgejo branch protection field `{flag}` is unavailable"
        ))
    })
}

fn review_location(item: &Value) -> Result<(&str, bool, u64), Error> {
    let path = required_text(item, "/path")?;
    let old = item.get("original_position").and_then(Value::as_u64);
    let new = item.get("position").and_then(Value::as_u64);
    match (old, new) {
        (Some(0), Some(line)) if line > 0 => Ok((path, false, line)),
        (Some(line), Some(0)) if line > 0 => Ok((path, true, line)),
        _ => Err(Error::Bad(
            "Forgejo review comment position unavailable".to_owned(),
        )),
    }
}

fn code_resolver(first: &Value) -> Result<Option<String>, Error> {
    match first.get("resolver") {
        Some(Value::Null) => Ok(None),
        Some(user) => {
            let id = user
                .get("id")
                .and_then(Value::as_u64)
                .filter(|id| *id > 0)
                .ok_or_else(|| {
                    Error::Bad("Forgejo code conversation resolver unavailable".to_owned())
                })?;
            Ok(Some(id.to_string()))
        }
        None => Err(Error::Bad(
            "Forgejo code conversation resolution unavailable".to_owned(),
        )),
    }
}

fn single_comment_thread(source: &str, item: &Value, body: &str) -> Result<InputThread, Error> {
    let comment = comment_of(item, body)?;
    let mut author_ids = BTreeMap::new();
    record_input_author(
        &mut author_ids,
        comment.id,
        item.pointer("/user/id").and_then(Value::as_u64),
        false,
    )?;
    Ok(InputThread {
        source: source.to_owned(),
        id: comment.id,
        comments: vec![comment],
        author_ids,
        resolved: false,
        resolver_id: None,
        resolved_through: None,
    })
}

fn source_branch(value: &Value) -> Result<&str, Error> {
    // When the source branch has been deleted, Forgejo's ref is refs/pull/N/head.
    required_text(value, "/head/label").or_else(|_| required_text(value, "/head/ref"))
}

fn mr_of(value: &Value) -> Result<MergeRequest, Error> {
    let bad = |what: &str| Error::Bad(format!("Forgejo pull request without {what}"));
    let number = value
        .get("number")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad("a number"))?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("a title"))?
        .to_owned();
    let body = value
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let head_branch = source_branch(value)?.to_owned();
    let head_sha = value
        .pointer("/head/sha")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("head.sha"))?
        .to_owned();
    let base_branch = value
        .pointer("/base/ref")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("base.ref"))?
        .to_owned();
    let draft = value
        .get("draft")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| title.starts_with("WIP:") || title.starts_with("Draft:"));
    let merged = value
        .get("merged")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let state = if merged {
        MergeRequestState::Merged
    } else if value.get("state").and_then(Value::as_str) == Some("open") {
        MergeRequestState::Open
    } else {
        MergeRequestState::Closed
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

fn input_body(value: &Value) -> Result<&str, Error> {
    value
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Bad("Forgejo Input body unavailable".to_owned()))
}

fn comment_of(value: &Value, body: &str) -> Result<Comment, Error> {
    let bad = |what: &str| Error::Bad(format!("Forgejo comment without {what}"));
    Ok(Comment {
        id: value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad("an id"))?,
        author: value
            .pointer("/user/login")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        body: body.to_owned(),
    })
}

fn forgejo_status_of(value: &Value, idx: usize) -> Result<CheckRun, Error> {
    let name = value
        .get("context")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Bad("Forgejo commit status without context".to_owned()))?
        .to_owned();
    let conclusion = match value.get("status").and_then(Value::as_str) {
        Some("success") => CheckConclusion::Pass,
        Some("failure" | "error") => CheckConclusion::Fail,
        _ => CheckConclusion::Pending,
    };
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
