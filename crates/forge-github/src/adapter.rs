use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use jidoka_forge::http::{
    Client, Conditional, ConditionalCache, DeployKeyApi, DeployKeys, FULL_SWEEP_EVERY,
};
use jidoka_forge::{
    CheckConclusion, CheckRun, Comment, Error, Forge, InputThread, Issue, MergeFiles, MergeMethod,
    MergeRequest, MergeRequestLookup, MergeRequestState, Repo, RepoRules, Revision, json_array,
    map_merge_conflict, path_segments, record_input_author, require_commit_sha, required_array,
    required_text, required_value, thread_id,
};
use serde_json::{Value, json};

const PAGE: usize = 100;
const INPUT_TIMEOUT: Duration = Duration::from_secs(20);

/// The last page GitHub serves at 100 an item: it refuses the next with 422.
const GITHUB_MAX_PAGE: usize = 10;

#[derive(Clone)]
struct CachedPage {
    etag: Option<String>,
    last_modified: Option<String>,
    issues: Vec<Issue>,
    /// Whether the unfiltered JSON page was full (pull requests included), which decides if another page follows.
    full: bool,
    hits_since_sweep: u32,
}

enum CacheUpdate {
    Store(CachedPage),
    Remove,
}

struct PageOutcome {
    issues: Vec<Issue>,
    full: bool,
    update: CacheUpdate,
}

type PageKey = (String, String, usize);

/// A GitHub at `base`, reached with a token.
pub struct Github {
    client: Client,
    enterprise_graphql: Option<Client>,
    pages: Mutex<BTreeMap<PageKey, CachedPage>>,
    cache: ConditionalCache,
}

impl Github {
    /// The API at `base` (`https://api.github.com`, or an Enterprise server's), used with `token`.
    #[must_use]
    pub fn new(base: &str, token: &str) -> Self {
        let header = ("Authorization", format!("Bearer {token}"));
        let enterprise_graphql = base
            .trim_end_matches('/')
            .strip_suffix("/api/v3")
            .map(|host| Client::new(&format!("{host}/api"), header.clone()));
        Self {
            client: Client::new(base, header),
            enterprise_graphql,
            pages: Mutex::new(BTreeMap::new()),
            cache: ConditionalCache::default(),
        }
    }

    fn cached_page(&self, repo: &Repo, page: usize) -> Option<CachedPage> {
        let guard = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .get(&(repo.owner.clone(), repo.name.clone(), page))
            .cloned()
    }

    fn clear_repo_cache(&self, repo: &Repo) {
        let mut guard = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|(owner, name, _), _| owner != &repo.owner || name != &repo.name);
    }

    fn commit_pages(&self, repo: &Repo, updates: Vec<(usize, CacheUpdate)>, last_page: usize) {
        let mut guard = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        for (page, update) in updates {
            let key = (repo.owner.clone(), repo.name.clone(), page);
            match update {
                CacheUpdate::Store(cached) => {
                    guard.insert(key, cached);
                }
                CacheUpdate::Remove => {
                    guard.remove(&key);
                }
            }
        }
        guard.retain(|(owner, name, page), _| {
            owner != &repo.owner || name != &repo.name || *page <= last_page
        });
    }

    fn fetch_page(&self, repo: &Repo, page: usize) -> Result<PageOutcome, Error> {
        let query = format!(
            "{}/issues?state=open&per_page={PAGE}&page={page}",
            path(repo)
        );
        let cached = self.cached_page(repo, page);
        let sweep = cached
            .as_ref()
            .is_some_and(|hit| hit.hits_since_sweep >= FULL_SWEEP_EVERY);
        let (etag, last_mod) = if sweep {
            (None, None)
        } else {
            (
                cached.as_ref().and_then(|hit| hit.etag.as_deref()),
                cached.as_ref().and_then(|hit| hit.last_modified.as_deref()),
            )
        };
        match self.client.get_conditional_with(&query, etag, last_mod)? {
            Conditional::NotModified => {
                let mut hit = if sweep { None } else { cached }
                    .ok_or_else(|| Error::Bad(format!("GET {query}: HTTP 304")))?;
                hit.hits_since_sweep = hit.hits_since_sweep.saturating_add(1);
                Ok(PageOutcome {
                    issues: hit.issues.clone(),
                    full: hit.full,
                    update: CacheUpdate::Store(hit),
                })
            }
            Conditional::Modified {
                body,
                etag,
                last_modified,
            } => {
                let (issues, full) = parse_page(&body)?;
                let update = if etag.is_some() || last_modified.is_some() {
                    CacheUpdate::Store(CachedPage {
                        etag,
                        last_modified,
                        issues: issues.clone(),
                        full,
                        hits_since_sweep: 0,
                    })
                } else {
                    CacheUpdate::Remove
                };
                Ok(PageOutcome {
                    issues,
                    full,
                    update,
                })
            }
        }
    }

    fn list_open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        let mut issues = Vec::new();
        let mut updates = Vec::new();
        let mut last_page = 0;
        for page in 1.. {
            if page > GITHUB_MAX_PAGE {
                // GitHub answers 422 for a page past the tenth of 100: say what the limit is, and do not ask.
                return Err(Error::Bad(format!(
                    "GitHub lists at most {} issues and pull requests of a repository by page, and this one has that many open or more",
                    GITHUB_MAX_PAGE * PAGE
                )));
            }
            let outcome = self.fetch_page(repo, page)?;
            updates.push((page, outcome.update));
            issues.extend(outcome.issues);
            last_page = page;
            // A page that is not full is the last: the next would be empty, or refused where GitHub cuts a listing short.
            if !outcome.full {
                break;
            }
        }
        self.commit_pages(repo, updates, last_page);
        Ok(issues)
    }
}

fn parse_page(listing: &Value) -> Result<(Vec<Issue>, bool), Error> {
    let items = listing
        .as_array()
        .ok_or_else(|| Error::Bad(format!("a list of issues was expected: {listing}")))?;
    let mut issues = Vec::new();
    for item in items
        .iter()
        .filter(|item| item.get("pull_request").is_none_or(Value::is_null))
    {
        issues.push(issue_of(item)?);
    }
    Ok((issues, items.len() >= PAGE))
}

fn path(repo: &Repo) -> String {
    format!("/repos/{}/{}", repo.owner, repo.name)
}

fn issue_of(value: &Value) -> Result<Issue, Error> {
    let bad = |what: &str| Error::Bad(format!("GitHub issue without {what}"));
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

impl Forge for Github {
    fn find_deploy_key(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<Option<u64>, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Github)?.find(title, public_key)
    }

    fn find_deploy_key_for_revocation(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<Option<u64>, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Github)?
            .find_for_revocation(title, public_key)
    }

    fn register_deploy_key(
        &self,
        repo: &Repo,
        title: &str,
        public_key: &str,
    ) -> Result<u64, Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Github)?.register(title, public_key)
    }

    fn revoke_deploy_key(&self, repo: &Repo, id: u64) -> Result<(), Error> {
        DeployKeys::new(&self.client, repo, DeployKeyApi::Github)?.revoke(id)
    }

    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        match self.list_open_issues(repo) {
            Ok(issues) => Ok(issues),
            Err(error) => {
                self.clear_repo_cache(repo);
                Err(error)
            }
        }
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
        let created = self
            .client
            .call(
                "POST",
                &format!("{}/pulls", path(repo)),
                Some(&json!({
                    "title": title,
                    "body": body,
                    "head": head_branch,
                    "base": base_branch,
                    "draft": draft,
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
        let pr = self
            .client
            .call("GET", &format!("{}/pulls/{number}", path(repo)), None)?;
        if pr.get("merged").and_then(Value::as_bool) != Some(true) {
            return Ok(None);
        }
        let Some(result) = pr.get("merge_commit_sha").and_then(Value::as_str) else {
            return Ok(None);
        };
        let head = required_text(&pr, "/head/sha")?;
        require_commit_sha(result)?;
        let commit =
            self.client
                .call("GET", &format!("{}/git/commits/{result}", path(repo)), None)?;
        // The merge result is not the source of a squash or rebase. Only a
        // corroborated second parent attests the source of a two-parent merge.
        let parents = required_array(&commit, "/parents")?;
        Ok(match parents {
            [_, source] if result != head && required_text(source, "/sha")? == head => {
                Some(head.to_owned())
            }
            _ => None,
        })
    }

    fn mark_ready(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        let pr = self
            .client
            .call("GET", &format!("{}/pulls/{number}", path(repo)), None)?;
        let node_id = pr
            .get("node_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                Error::Bad("GitHub mark pull request ready: expected nonempty node_id".to_owned())
            })?;
        let query = "mutation($id: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $id }) { pullRequest { isDraft } } }";
        let resp = self.graphql(
            query,
            &json!({"id": node_id}),
            Instant::now() + INPUT_TIMEOUT,
        )?;
        if resp
            .pointer("/data/markPullRequestReadyForReview/pullRequest/isDraft")
            .and_then(Value::as_bool)
            == Some(false)
        {
            Ok(())
        } else {
            Err(Error::Bad(
                "GitHub mark pull request ready: isDraft was not confirmed false".to_owned(),
            ))
        }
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
        let merge_method = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
            MergeMethod::FastForward => {
                return Err(Error::Bad(
                    "GitHub does not support fast-forward merges".to_owned(),
                ));
            }
        };
        self.require_clean_merge(repo, number, expected_head_sha)?;
        before_send()?;
        let answer = self.client.call(
            "PUT",
            &format!("{}/pulls/{number}/merge", path(repo)),
            Some(&json!({
                "sha": expected_head_sha,
                "merge_method": merge_method,
            })),
        )?;
        if answer.get("merged").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(Error::Bad("GitHub did not confirm the merge".to_owned()))
        }
    }

    fn list_comments(&self, repo: &Repo, number: u64) -> Result<Vec<Comment>, Error> {
        let listing = self.client.call(
            "GET",
            &format!("{}/issues/{number}/comments?per_page={PAGE}", path(repo)),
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
            self.visit_pages(
                &format!("{prefix}/issues/{number}/comments?sort=created"),
                |item| {
                    threads.push(single_comment_thread(source, item, input_body(item)?)?);
                    Ok(())
                },
            )?;
        }
        let Some(mr) = mr else {
            return Ok(threads);
        };
        self.visit_pages(&format!("{prefix}/pulls/{mr}/reviews?"), |item| {
            match item.get("state").and_then(Value::as_str) {
                Some("PENDING") => return Ok(()),
                Some("APPROVED" | "CHANGES_REQUESTED" | "COMMENTED" | "DISMISSED") => {}
                _ => {
                    return Err(Error::Bad(
                        "GitHub review publication unavailable".to_owned(),
                    ));
                }
            }
            let body = input_body(item)?;
            if !body.trim().is_empty() {
                threads.push(single_comment_thread("merge_request:review", item, body)?);
            }
            Ok(())
        })?;
        self.code_threads(repo, mr, &mut threads)?;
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
        let prefix = path(repo);
        let info = self.client.call("GET", &prefix, None)?;
        let default_branch = required_text(&info, "/default_branch")?.to_owned();
        let allowed_merge_methods = [
            ("/allow_merge_commit", MergeMethod::Merge),
            ("/allow_squash_merge", MergeMethod::Squash),
            ("/allow_rebase_merge", MergeMethod::Rebase),
        ]
        .into_iter()
        .filter_map(|(key, method)| {
            (info.pointer(key).and_then(Value::as_bool) == Some(true)).then_some(method)
        })
        .collect();
        let branch = path_segments(&default_branch).replace('/', "%2F");
        let mut rules = RepoRules {
            default_branch,
            allowed_merge_methods,
            required_checks: Vec::new(),
            require_up_to_date: false,
            require_signed_commits: false,
        };
        self.legacy_branch_rules(&format!("{prefix}/branches/{branch}"), &mut rules)?;
        self.visit_pages(&format!("{prefix}/rules/branches/{branch}?"), |rule| {
            apply_ruleset_rule(rule, &mut rules)
        })?;
        rules.required_checks.sort_unstable();
        rules.required_checks.dedup();
        if rules.require_signed_commits {
            // GitHub checks the source commits too, even for squash. This adapter does not attest those signatures.
            rules.allowed_merge_methods.clear();
        }
        Ok(rules)
    }

    fn check_runs(&self, repo: &Repo, head_sha: &str) -> Result<Vec<CheckRun>, Error> {
        let prefix = path(repo);
        let mut out = Vec::new();
        let mut ids = BTreeSet::new();
        let mut total = None;
        for page in 1..=GITHUB_MAX_PAGE {
            let query =
                format!("{prefix}/commits/{head_sha}/check-runs?per_page={PAGE}&page={page}");
            let resp = self.cache.get(&self.client, &query)?;
            let count = resp
                .get("total_count")
                .and_then(Value::as_u64)
                .and_then(|count| usize::try_from(count).ok())
                .ok_or_else(|| Error::Bad("invalid GitHub check-run total_count".to_owned()))?;
            if count > PAGE * GITHUB_MAX_PAGE {
                return Err(Error::Bad(format!(
                    "more than {GITHUB_MAX_PAGE} GitHub check-run pages"
                )));
            }
            if *total.get_or_insert(count) != count {
                return Err(Error::Bad(
                    "GitHub check-run total_count changed between pages".to_owned(),
                ));
            }
            let runs = resp
                .get("check_runs")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::Bad("GitHub check_runs array expected".to_owned()))?;
            if runs.len() != (count - out.len()).min(PAGE) {
                return Err(Error::Bad(
                    "GitHub check-run page size does not match total_count".to_owned(),
                ));
            }
            for item in runs {
                let run = github_check_of(item)?;
                if !ids.insert(run.completed_at_ms) {
                    return Err(Error::Bad("duplicate GitHub check run ID".to_owned()));
                }
                out.push(run);
            }
            if out.len() == count {
                break;
            }
        }
        add_legacy_statuses(self, repo, head_sha, &mut out)?;
        Ok(out)
    }

    fn merge_request_check_runs(
        &self,
        repo: &Repo,
        number: u64,
        head_sha: &str,
        base_sha: &str,
    ) -> Result<Vec<CheckRun>, Error> {
        let prefix = path(repo);
        let pr = self
            .client
            .call("GET", &format!("{prefix}/pulls/{number}"), None)?;
        if required_text(&pr, "/state")? != "open"
            || pr.get("merged").and_then(Value::as_bool) != Some(false)
        {
            return Err(Error::Bad(format!(
                "GitHub did not confirm pull request #{number} is open and unmerged"
            )));
        }
        if required_text(&pr, "/head/sha")? != head_sha {
            return Err(Error::Bad(format!(
                "GitHub pull request #{number} head changed from {head_sha}"
            )));
        }
        if required_text(&pr, "/base/sha")? != base_sha {
            return Err(Error::Bad(format!(
                "GitHub pull request #{number} base changed from {base_sha}"
            )));
        }
        match pr.get("mergeable").and_then(Value::as_bool) {
            Some(true) => {}
            Some(false) => {
                return Err(Error::Conflict(format!(
                    "GitHub pull request #{number} has a merge conflict at source head {head_sha}"
                )));
            }
            None => {
                return Err(Error::Bad(format!(
                    "GitHub mergeability is not available for pull request #{number}"
                )));
            }
        }
        let test_sha = required_text(&pr, "/merge_commit_sha")?;
        require_commit_sha(test_sha)?;
        let commit = self
            .client
            .call("GET", &format!("{prefix}/git/commits/{test_sha}"), None)?;
        if !matches!(
            required_array(&commit, "/parents")?,
            [base, head] if required_text(base, "/sha")? == base_sha
                && required_text(head, "/sha")? == head_sha
        ) {
            return Err(Error::Bad(format!(
                "GitHub test merge commit {test_sha} does not match the observed base and head"
            )));
        }

        // Any status on the test merge takes precedence over all source checks.
        let checks = self.check_runs(repo, test_sha)?;
        if checks.is_empty() {
            self.check_runs(repo, head_sha)
        } else {
            Ok(checks)
        }
    }

    fn merge_request_files(&self, repo: &Repo, number: u64) -> Result<Vec<String>, Error> {
        let mut files = Vec::new();
        for page in 1.. {
            if page > GITHUB_MAX_PAGE {
                return Err(Error::Bad(format!(
                    "more than {GITHUB_MAX_PAGE} pull-request file pages"
                )));
            }
            let query = format!(
                "{}/pulls/{number}/files?per_page={PAGE}&page={page}",
                path(repo)
            );
            let resp = self.cache.get(&self.client, &query)?;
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
        match self
            .client
            .call("GET", &format!("{}/branches/{encoded}", path(repo)), None)
        {
            Ok(val) => Ok(Some(Revision {
                sha: required_text(&val, "/commit/sha")?.to_owned(),
                tree: required_text(&val, "/commit/commit/tree/sha")?.to_owned(),
            })),
            Err(Error::NotFound(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn compare_for_merge(
        &self,
        repo: &Repo,
        base_sha: &str,
        head_sha: &str,
    ) -> Result<MergeFiles, Error> {
        require_commit_sha(base_sha)?;
        require_commit_sha(head_sha)?;
        let response = self.client.call(
            "GET",
            &format!(
                "{}/compare/{base_sha}...{head_sha}?per_page=1&page=1",
                path(repo)
            ),
            None,
        )?;
        let (merge_base, count) = comparison_ancestry(&response, base_sha)?;
        let last_page;
        let observed_head = match count {
            0 => merge_base,
            1 => required_text(&response, "/commits/0/sha")?,
            _ => {
                last_page = self.client.call(
                    "GET",
                    &format!(
                        "{}/compare/{base_sha}...{head_sha}?per_page=1&page={count}",
                        path(repo)
                    ),
                    None,
                )?;
                comparison_last_head(&last_page, base_sha, merge_base, count)?
            }
        };
        if observed_head != head_sha {
            return Err(Error::Bad(
                "GitHub comparison returned a different head".to_owned(),
            ));
        }
        if count > 0 && (base_sha == head_sha || merge_base == head_sha) {
            return Err(Error::Bad(
                "GitHub comparison commit count contradicts its ancestry".to_owned(),
            ));
        }
        Ok(MergeFiles {
            paths: compare_paths(&response),
            up_to_date: merge_base == base_sha,
        })
    }
}

impl Github {
    fn require_clean_merge(
        &self,
        repo: &Repo,
        number: u64,
        expected_head_sha: &str,
    ) -> Result<(), Error> {
        let query = "query($owner:String!,$name:String!,$number:Int!) {
            repository(owner:$owner,name:$name) { pullRequest(number:$number) {
                mergeStateStatus headRefOid state isDraft
            } }
        }";
        let answer = self.graphql(
            query,
            &json!({"owner": repo.owner, "name": repo.name, "number": number}),
            Instant::now() + INPUT_TIMEOUT,
        )?;
        let pull = answer
            .pointer("/data/repository/pullRequest")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                Error::Bad("GitHub pull request merge state is unavailable".to_owned())
            })?;
        let head = pull
            .get("headRefOid")
            .and_then(Value::as_str)
            .filter(|head| !head.is_empty())
            .ok_or_else(|| Error::Bad("GitHub pull request head is unavailable".to_owned()))?;
        if head != expected_head_sha {
            return Err(Error::Conflict(
                "GitHub pull request source head moved".to_owned(),
            ));
        }
        if pull.get("state").and_then(Value::as_str) != Some("OPEN")
            || pull.get("isDraft").and_then(Value::as_bool) != Some(false)
        {
            return Err(Error::Bad(
                "GitHub pull request is not confirmed open and ready for review".to_owned(),
            ));
        }
        let reason = match pull.get("mergeStateStatus").and_then(Value::as_str) {
            Some("CLEAN") => return Ok(()),
            Some("DIRTY") => {
                return Err(Error::Conflict(
                    "GitHub cannot create the merge commit cleanly (DIRTY)".to_owned(),
                ));
            }
            Some("BLOCKED") => "merge is blocked (BLOCKED)",
            Some("UNSTABLE") => "commit status is not passing (UNSTABLE)",
            Some("BEHIND") => "source head is not up to date (BEHIND)",
            Some("HAS_HOOKS") => "merge is not confirmed clean (HAS_HOOKS)",
            _ => "merge state is unknown or not confirmed clean",
        };
        Err(Error::Bad(format!("GitHub pull request: {reason}")))
    }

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
        let full_name = format!("{}/{}", repo.owner, repo.name);
        let head = path_segments(&format!("{}:{head_branch}", repo.owner)).replace('/', "%2F");
        let state = if lookup.includes_history() {
            "all"
        } else {
            "open"
        };
        let query = format!("{}/pulls?state={state}&head={head}", path(repo));
        self.visit_pages(&query, |item| {
            if required_text(item, "/head/ref")? != head_branch
                || item.pointer("/head/repo").is_some_and(Value::is_null)
            {
                return Ok(());
            }
            let source = required_text(item, "/head/repo/full_name")?;
            if source.eq_ignore_ascii_case(&full_name) {
                lookup.consider(mr_of(item)?);
            }
            Ok(())
        })?;
        lookup.finish()
    }

    fn legacy_branch_rules(&self, branch_url: &str, rules: &mut RepoRules) -> Result<(), Error> {
        let protection_url = format!("{branch_url}/protection");
        let protection = match self.client.call("GET", &protection_url, None) {
            Ok(value) => value,
            Err(Error::NotFound(_)) => {
                let branch = self.client.call("GET", branch_url, None)?;
                if branch.get("protected").and_then(Value::as_bool) == Some(false)
                    || branch
                        .pointer("/protection/enabled")
                        .and_then(Value::as_bool)
                        == Some(false)
                {
                    return Ok(());
                }
                return Err(Error::Bad(
                    "GitHub classic branch protection is not visible".to_owned(),
                ));
            }
            Err(error) => return Err(error),
        };
        apply_classic_requirements(&protection, rules)?;
        rules.require_signed_commits =
            self.classic_signatures_required(&protection_url, &protection)?;
        if protection
            .pointer("/required_linear_history/enabled")
            .and_then(Value::as_bool)
            == Some(true)
        {
            rules
                .allowed_merge_methods
                .retain(|method| *method != MergeMethod::Merge);
        }
        if protection
            .pointer("/lock_branch/enabled")
            .and_then(Value::as_bool)
            == Some(true)
        {
            rules.allowed_merge_methods.clear();
        }
        Ok(())
    }

    fn classic_signatures_required(
        &self,
        protection_url: &str,
        protection: &Value,
    ) -> Result<bool, Error> {
        if let Some(value) = protection.pointer("/required_signatures/enabled") {
            return bool_rule(value, "required_signatures.enabled");
        }
        match self.client.call(
            "GET",
            &format!("{protection_url}/required_signatures"),
            None,
        ) {
            Ok(value) => bool_rule(
                required_value(&value, "/enabled")?,
                "required_signatures.enabled",
            ),
            Err(Error::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }
    fn visit_pages(
        &self,
        query: &str,
        mut visit: impl FnMut(&Value) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let separator = if query.ends_with('?') { "" } else { "&" };
        for page in 1..=GITHUB_MAX_PAGE {
            let listing = self.client.call(
                "GET",
                &format!("{query}{separator}per_page={PAGE}&page={page}"),
                None,
            )?;
            let items = json_array(&listing, "paged GitHub listing")?;
            for item in items {
                visit(item)?;
            }
            if items.len() < PAGE {
                return Ok(());
            }
        }
        Err(Error::Bad(format!(
            "GitHub listing exceeds {GITHUB_MAX_PAGE} pages: {query}"
        )))
    }

    fn graphql(&self, query: &str, variables: &Value, deadline: Instant) -> Result<Value, Error> {
        let client = self.enterprise_graphql.as_ref().unwrap_or(&self.client);
        let answer = client.call_before(
            "POST",
            "/graphql",
            Some(&json!({"query": query, "variables": variables})),
            deadline,
        )?;
        if answer.get("errors").is_some() {
            return Err(Error::Bad(
                "GitHub GraphQL observation unavailable".to_owned(),
            ));
        }
        Ok(answer)
    }

    fn code_threads(&self, repo: &Repo, mr: u64, out: &mut Vec<InputThread>) -> Result<(), Error> {
        let query = "query($owner:String!,$name:String!,$number:Int!,$after:String) {
            repository(owner:$owner,name:$name) { pullRequest(number:$number) {
                reviewThreads(first:50,after:$after) { pageInfo { hasNextPage endCursor }
                    nodes { id isResolved resolvedBy { databaseId } comments(first:50) {
                        pageInfo { hasNextPage endCursor } nodes {
                            fullDatabaseId body author { login ... on User { databaseId } ... on Bot { databaseId } }
                            state pullRequestReview { state }
                        }
                    } }
                }
            } }
        }";
        let deadline = Instant::now() + INPUT_TIMEOUT;
        let mut after = None;
        for _ in 0..jidoka_forge::MAX_PAGES {
            let answer = self.graphql(
                query,
                &json!({"owner": repo.owner, "name": repo.name, "number": mr, "after": after}),
                deadline,
            )?;
            let listing = required_value(&answer, "/data/repository/pullRequest/reviewThreads")?;
            for thread in required_array(listing, "/nodes")? {
                let native_id = required_text(thread, "/id")?;
                let resolved = thread
                    .get("isResolved")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| Error::Bad("GitHub thread resolution unavailable".to_owned()))?;
                let mut input = InputThread {
                    source: format!("code:{native_id}"),
                    id: thread_id(native_id),
                    comments: Vec::new(),
                    author_ids: BTreeMap::new(),
                    resolved,
                    resolver_id: thread
                        .pointer("/resolvedBy/databaseId")
                        .and_then(Value::as_u64)
                        .filter(|id| resolved && *id > 0)
                        .map(|id| id.to_string()),
                    // GitHub exposes the actor but not which comments were present on resolution.
                    resolved_through: None,
                };
                self.code_comments(
                    native_id,
                    required_value(thread, "/comments")?,
                    &mut input,
                    deadline,
                )?;
                if !input.comments.is_empty() {
                    out.push(input);
                }
            }
            let Some(cursor) = next_cursor(listing)? else {
                return Ok(());
            };
            after = Some(cursor.to_owned());
        }
        Err(Error::Bad(
            "GitHub code threads exceed page limit".to_owned(),
        ))
    }

    fn code_comments(
        &self,
        native_id: &str,
        first: &Value,
        out: &mut InputThread,
        deadline: Instant,
    ) -> Result<(), Error> {
        let query = "query($id:ID!,$after:String!) {
            node(id:$id) { ... on PullRequestReviewThread {
                comments(first:50,after:$after) { pageInfo { hasNextPage endCursor }
                    nodes {
                        fullDatabaseId body author { login ... on User { databaseId } ... on Bot { databaseId } }
                        state pullRequestReview { state }
                    }
                }
            } }
        }";
        let mut response;
        let mut page = first;
        let mut has_comments = false;
        for _ in 0..jidoka_forge::MAX_PAGES {
            let comments = required_array(page, "/nodes")?;
            has_comments |= !comments.is_empty();
            for comment in comments {
                if !published_code_comment(comment)? {
                    continue;
                }
                let id = comment
                    .get("fullDatabaseId")
                    .and_then(|id| id.as_u64().or_else(|| id.as_str()?.parse().ok()))
                    .ok_or_else(|| Error::Bad("GitHub code comment id unavailable".to_owned()))?;
                record_input_author(
                    &mut out.author_ids,
                    id,
                    comment
                        .pointer("/author/databaseId")
                        .and_then(Value::as_u64),
                    out.resolved,
                )?;
                out.comments.push(Comment {
                    id,
                    author: comment
                        .pointer("/author/login")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    body: input_body(comment)?.to_owned(),
                });
            }
            let Some(cursor) = next_cursor(page)? else {
                if !has_comments {
                    return Err(Error::Bad(
                        "GitHub code thread has no visible comments".to_owned(),
                    ));
                }
                return Ok(());
            };
            response = self.graphql(query, &json!({"id": native_id, "after": cursor}), deadline)?;
            page = required_value(&response, "/data/node/comments")?;
        }
        Err(Error::Bad(
            "GitHub code comments exceed page limit".to_owned(),
        ))
    }
}

fn published_code_comment(comment: &Value) -> Result<bool, Error> {
    let state = comment.get("state").and_then(Value::as_str);
    let review = comment.get("pullRequestReview");
    let review_state = review
        .and_then(|review| review.get("state"))
        .and_then(Value::as_str);
    match (state, review_state) {
        (Some("PENDING"), _) | (_, Some("PENDING")) => Ok(false),
        (Some("SUBMITTED"), Some("APPROVED" | "CHANGES_REQUESTED" | "COMMENTED" | "DISMISSED")) => {
            Ok(true)
        }
        // GitHub's review association is nullable; the comment state can confirm publication.
        (Some("SUBMITTED"), None) if review == Some(&Value::Null) => Ok(true),
        _ => Err(Error::Bad(
            "GitHub code comment publication unavailable".to_owned(),
        )),
    }
}

fn bool_rule(value: &Value, rule: &str) -> Result<bool, Error> {
    value
        .as_bool()
        .ok_or_else(|| Error::Bad(format!("GitHub rule {rule} is not a boolean")))
}

fn apply_classic_status_checks(value: &Value, rules: &mut RepoRules) -> Result<(), Error> {
    let checks = required_array(value, "/checks")?;
    for check in checks {
        let source = check.get("app_id").ok_or_else(|| {
            Error::Bad("GitHub classic required status check lacks its source".to_owned())
        })?;
        ensure_unbound_check(Some(source))?;
        rules
            .required_checks
            .push(required_text(check, "/context")?.to_owned());
    }
    for context in required_array(value, "/contexts")? {
        let name = context
            .as_str()
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                Error::Bad("GitHub required status check lacks its context name".to_owned())
            })?;
        if !rules.required_checks.iter().any(|known| known == name) {
            return Err(Error::Bad(format!(
                "GitHub status check `{name}` lacks its source"
            )));
        }
    }
    rules.require_up_to_date |=
        bool_rule(required_value(value, "/strict")?, "strict")? && !checks.is_empty();
    Ok(())
}

fn apply_classic_requirements(protection: &Value, rules: &mut RepoRules) -> Result<(), Error> {
    if !protection.is_object() {
        return Err(Error::Bad("invalid GitHub branch protection".to_owned()));
    }
    if protection
        .get("restrictions")
        .is_some_and(|value| !value.is_null())
    {
        return Err(Error::Bad(
            "GitHub classic branch protection restricts who can update the branch; these restrictions are not supported"
                .to_owned(),
        ));
    }
    if let Some(checks) = protection
        .get("required_status_checks")
        .filter(|v| !v.is_null())
    {
        apply_classic_status_checks(checks, rules)?;
    }
    if let Some(review) = protection
        .get("required_pull_request_reviews")
        .filter(|v| !v.is_null())
    {
        ensure_review_supported(
            review,
            "/require_code_owner_reviews",
            "/require_last_push_approval",
        )?;
    }
    if protection
        .pointer("/required_conversation_resolution/enabled")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return Err(Error::Bad(
            "GitHub native conversation requirements are not supported".to_owned(),
        ));
    }
    Ok(())
}
fn apply_ruleset_status_checks(value: &Value, rules: &mut RepoRules) -> Result<(), Error> {
    let checks = required_array(value, "/required_status_checks")?;
    for check in checks {
        ensure_unbound_check(check.get("integration_id"))?;
        rules
            .required_checks
            .push(required_text(check, "/context")?.to_owned());
    }
    let strict = "strict_required_status_checks_policy";
    rules.require_up_to_date |= bool_rule(
        required_value(value, "/strict_required_status_checks_policy")?,
        strict,
    )? && !checks.is_empty();
    Ok(())
}

fn ensure_unbound_check(source: Option<&Value>) -> Result<(), Error> {
    match source {
        None | Some(Value::Null) => Ok(()),
        Some(value) if value.as_i64() == Some(-1) => Ok(()),
        Some(_) => Err(Error::Bad(
            "GitHub required status checks bound to an App are not supported".to_owned(),
        )),
    }
}

fn ensure_review_supported(
    review: &Value,
    code_owners: &str,
    last_push: &str,
) -> Result<(), Error> {
    if review
        .pointer("/required_approving_review_count")
        .and_then(Value::as_u64)
        .is_some_and(|count| count > 0)
        || [code_owners, last_push]
            .iter()
            .any(|field| review.pointer(field).and_then(Value::as_bool) == Some(true))
    {
        return Err(Error::Bad(
            "GitHub native review requirements are not supported".to_owned(),
        ));
    }
    Ok(())
}

fn apply_ruleset_rule(rule: &Value, rules: &mut RepoRules) -> Result<(), Error> {
    match required_text(rule, "/type")? {
        "required_signatures" => rules.require_signed_commits = true,
        "required_status_checks" => {
            apply_ruleset_status_checks(required_value(rule, "/parameters")?, rules)?;
        }
        "required_linear_history" => rules
            .allowed_merge_methods
            .retain(|method| *method != MergeMethod::Merge),
        "pull_request" => {
            apply_pull_request_rule(required_value(rule, "/parameters")?, rules)?;
        }
        "creation" | "deletion" | "non_fast_forward" => {}
        kind => {
            return Err(Error::Bad(format!(
                "unsupported GitHub branch ruleset rule: {kind}"
            )));
        }
    }
    Ok(())
}

fn apply_pull_request_rule(parameters: &Value, rules: &mut RepoRules) -> Result<(), Error> {
    ensure_review_supported(
        parameters,
        "/require_code_owner_review",
        "/require_last_push_approval",
    )?;
    if parameters
        .pointer("/required_review_thread_resolution")
        .and_then(Value::as_bool)
        == Some(true)
        || parameters
            .get("required_reviewers")
            .and_then(Value::as_array)
            .is_some_and(|reviewers| !reviewers.is_empty())
    {
        return Err(Error::Bad(
            "unsupported GitHub pull request ruleset requirements".to_owned(),
        ));
    }
    if let Some(methods) = parameters.get("allowed_merge_methods") {
        let methods = json_array(methods, "GitHub ruleset merge methods")?;
        rules.allowed_merge_methods.retain(|method| {
            methods
                .iter()
                .any(|allowed| allowed.as_str() == Some(method.as_str()))
        });
    }
    Ok(())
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

fn comparison_ancestry<'a>(response: &'a Value, base_sha: &str) -> Result<(&'a str, u64), Error> {
    if required_text(response, "/base_commit/sha")? != base_sha {
        return Err(Error::Bad(
            "GitHub comparison returned a different base".to_owned(),
        ));
    }
    let merge_base = required_text(response, "/merge_base_commit/sha")?;
    require_commit_sha(merge_base)?;
    let count = response
        .get("total_commits")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::Bad("GitHub comparison commit count unavailable".to_owned()))?;
    Ok((merge_base, count))
}

fn comparison_last_head<'a>(
    page: &'a Value,
    base_sha: &str,
    merge_base: &str,
    count: u64,
) -> Result<&'a str, Error> {
    if required_text(page, "/base_commit/sha")? != base_sha
        || required_text(page, "/merge_base_commit/sha")? != merge_base
        || page.get("total_commits").and_then(Value::as_u64) != Some(count)
    {
        return Err(Error::Bad("GitHub comparison pages disagree".to_owned()));
    }
    required_text(page, "/commits/0/sha")
}
fn compare_paths(response: &Value) -> Option<Vec<String>> {
    let files = response.get("files")?.as_array()?;
    // GitHub only returns files on page one, capped at 300.
    if files.len() >= 300 || !matches!(response.get("truncated"), None | Some(Value::Bool(false))) {
        return None;
    }
    let mut paths = BTreeSet::new();
    for file in files {
        paths.insert(compare_path(file, "/filename")?);
        let renamed = match file.get("status")?.as_str()? {
            "renamed" => true,
            "added" | "removed" | "modified" | "copied" | "changed" | "unchanged" => false,
            _ => return None,
        };
        if renamed || file.get("previous_filename").is_some() {
            paths.insert(compare_path(file, "/previous_filename")?);
        }
    }
    Some(paths.into_iter().map(str::to_owned).collect())
}

fn compare_path<'a>(file: &'a Value, pointer: &str) -> Option<&'a str> {
    let path = file.pointer(pointer)?.as_str()?;
    (!path.is_empty() && !path.contains(['\0', '\u{fffd}'])).then_some(path)
}

fn next_cursor(listing: &Value) -> Result<Option<&str>, Error> {
    match listing
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
    {
        Some(true) => required_text(listing, "/pageInfo/endCursor").map(Some),
        Some(false) => Ok(None),
        None => Err(Error::Bad(
            "GitHub GraphQL pagination unavailable".to_owned(),
        )),
    }
}

fn mr_of(value: &Value) -> Result<MergeRequest, Error> {
    let bad = |what: &str| Error::Bad(format!("GitHub pull request without {what}"));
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
    let head_branch = value
        .pointer("/head/ref")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("head.ref"))?
        .to_owned();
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
    let draft = value.get("draft").and_then(Value::as_bool).unwrap_or(false);
    let merged = value
        .get("merged")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || value.get("merged_at").is_some_and(|v| !v.is_null());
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
        .ok_or_else(|| Error::Bad("GitHub Input body unavailable".to_owned()))
}

fn comment_of(value: &Value, body: &str) -> Result<Comment, Error> {
    let bad = |what: &str| Error::Bad(format!("GitHub comment without {what}"));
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

fn add_legacy_statuses(
    github: &Github,
    repo: &Repo,
    head_sha: &str,
    runs: &mut Vec<CheckRun>,
) -> Result<(), Error> {
    let query = format!("{}/commits/{head_sha}/statuses?", path(repo));
    let mut latest = BTreeMap::<String, CheckRun>::new();
    github.visit_pages(&query, |item| {
        let name = required_text(item, "/context")?;
        let completed_at_ms = item
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Bad("GitHub commit status id unavailable".to_owned()))?;
        let conclusion = match required_text(item, "/state")? {
            "success" => CheckConclusion::Pass,
            "failure" | "error" => CheckConclusion::Fail,
            _ => CheckConclusion::Pending,
        };
        if latest
            .get(name)
            .is_none_or(|current| current.completed_at_ms < completed_at_ms)
        {
            latest.insert(
                name.to_owned(),
                CheckRun {
                    name: name.to_owned(),
                    conclusion,
                    completed_at_ms,
                },
            );
        }
        Ok(())
    })?;
    if latest.is_empty() {
        return Ok(());
    }
    let checks = runs.len();
    for status in latest.into_values() {
        if let Some(check) = runs
            .iter_mut()
            .take(checks)
            .filter(|check| check.name == status.name)
            .max_by_key(|check| check.completed_at_ms)
        {
            // A legacy status and a Checks API run with the same required name
            // must both pass. Their database IDs are not comparable.
            check.conclusion = match (check.conclusion, status.conclusion) {
                (CheckConclusion::ActionRequired, CheckConclusion::Fail) => {
                    CheckConclusion::ActionRequiredWithFailure
                }
                (CheckConclusion::ActionRequired, _) => CheckConclusion::ActionRequired,
                (CheckConclusion::Fail, _) | (_, CheckConclusion::Fail) => CheckConclusion::Fail,
                (_, CheckConclusion::Pending) => CheckConclusion::Pending,
                (conclusion, _) => conclusion,
            };
        } else {
            // No Checks API run supplies this name.
            runs.push(status);
        }
    }
    Ok(())
}

fn github_check_of(value: &Value) -> Result<CheckRun, Error> {
    let name = required_text(value, "/name")?.to_owned();
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let conclusion = if status == "completed" {
        match value.get("conclusion").and_then(Value::as_str) {
            Some("success") => CheckConclusion::Pass,
            Some("action_required") => CheckConclusion::ActionRequired,
            Some("neutral") => CheckConclusion::Neutral,
            Some("skipped") => CheckConclusion::Skipped,
            Some("failure" | "cancelled" | "timed_out" | "startup_failure" | "stale") => {
                CheckConclusion::Fail
            }
            _ => CheckConclusion::Pending,
        }
    } else {
        CheckConclusion::Pending
    };
    let completed_at_ms = value
        .get("id")
        .and_then(Value::as_i64)
        .filter(|&id| id > 0)
        .ok_or_else(|| Error::Bad("GitHub check run without a positive id".to_owned()))?;
    Ok(CheckRun {
        name,
        conclusion,
        completed_at_ms,
    })
}
