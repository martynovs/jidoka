use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use jidoka_forge::http::{Client, Conditional, ConditionalCache, FULL_SWEEP_EVERY};
use jidoka_forge::{
    CheckConclusion, CheckRun, Comment, Error, Forge, Issue, MergeMethod, MergeRequest,
    MergeRequestState, Repo, RepoRules, map_merge_conflict, path_segments,
};
use serde_json::{Value, json};

const PAGE: usize = 100;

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
    pages: Mutex<BTreeMap<PageKey, CachedPage>>,
    cache: ConditionalCache,
}

impl Github {
    /// The API at `base` (`https://api.github.com`, or an Enterprise server's), used with `token`.
    #[must_use]
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            client: Client::new(base, ("Authorization", format!("Bearer {token}"))),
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
    let bad = |what: &str| Error::Bad(format!("an issue without {what}: {value}"));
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
    fn open_issues(&self, repo: &Repo) -> Result<Vec<Issue>, Error> {
        match self.list_open_issues(repo) {
            Ok(issues) => Ok(issues),
            Err(error) => {
                self.clear_repo_cache(repo);
                Err(error)
            }
        }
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
        let what = format!("{}/{}: {file}", repo.owner, repo.name);
        match self.client.call(
            "GET",
            &format!("{}/contents/{}", path(repo), path_segments(file)),
            None,
        ) {
            Ok(answer) => jidoka_forge::file_of(&answer, &what),
            Err(Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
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
        let head_query = format!("{}:{head_branch}", repo.owner);
        let listing = self.client.call(
            "GET",
            &format!(
                "{}/pulls?state=open&head={}",
                path(repo),
                path_segments(&head_query)
            ),
            None,
        )?;
        let items = listing.as_array().ok_or_else(|| {
            Error::Bad(format!("a list of pull requests was expected: {listing}"))
        })?;
        items.first().map(mr_of).transpose()
    }

    fn merge_request(&self, repo: &Repo, number: u64) -> Result<MergeRequest, Error> {
        let value = self
            .client
            .call("GET", &format!("{}/pulls/{number}", path(repo)), None)?;
        mr_of(&value)
    }

    fn mark_ready(&self, repo: &Repo, number: u64) -> Result<(), Error> {
        let pr = self
            .client
            .call("GET", &format!("{}/pulls/{number}", path(repo)), None)?;
        let node_id = pr
            .get("node_id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Bad(format!("pull request without node_id: {pr}")))?;
        let query = "mutation($id: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $id }) { pullRequest { isDraft } } }";
        let resp = self.client.call(
            "POST",
            "/graphql",
            Some(&json!({"query": query, "variables": {"id": node_id}})),
        )?;
        if resp
            .get("errors")
            .and_then(Value::as_array)
            .is_some_and(|e| !e.is_empty())
        {
            return Err(Error::Bad(format!("mark_ready graphql error: {resp}")));
        }
        Ok(())
    }

    fn merge(
        &self,
        repo: &Repo,
        number: u64,
        expected_head_sha: &str,
        method: MergeMethod,
    ) -> Result<(), Error> {
        let merge_method = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase | MergeMethod::FastForward => "rebase",
        };
        self.client
            .call(
                "PUT",
                &format!("{}/pulls/{number}/merge", path(repo)),
                Some(&json!({
                    "sha": expected_head_sha,
                    "merge_method": merge_method,
                })),
            )
            .map(drop)
            .map_err(map_merge_conflict)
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
        items.iter().map(comment_of).collect()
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

    fn repo_rules(&self, repo: &Repo) -> Result<RepoRules, Error> {
        let info = self.client.call("GET", &path(repo), None)?;
        let default_branch = info
            .get("default_branch")
            .and_then(Value::as_str)
            .unwrap_or("main")
            .to_owned();
        let mut allowed = Vec::new();
        if info
            .get("allow_merge_commit")
            .and_then(Value::as_bool)
            .unwrap_or(true)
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
            .get("allow_rebase_merge")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            allowed.push(MergeMethod::Rebase);
        }
        let prot_path = format!(
            "{}/branches/{}/protection",
            path(repo),
            path_segments(&default_branch)
        );
        let protection = match self.client.call("GET", &prot_path, None) {
            Ok(v) => Some(v),
            Err(Error::NotFound(_)) => None,
            Err(err) => return Err(err),
        };
        let required_checks = protection
            .as_ref()
            .and_then(|p| p.pointer("/required_status_checks/contexts"))
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            });
        let require_up_to_date = protection
            .as_ref()
            .and_then(|p| p.pointer("/required_status_checks/strict"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let require_signed_commits = protection
            .as_ref()
            .and_then(|p| p.pointer("/required_signatures/enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(RepoRules {
            default_branch,
            allowed_merge_methods: allowed,
            required_checks,
            require_up_to_date,
            require_signed_commits,
        })
    }

    fn check_runs(&self, repo: &Repo, head_sha: &str) -> Result<Vec<CheckRun>, Error> {
        let mut out = Vec::new();
        for page in 1.. {
            if page > GITHUB_MAX_PAGE {
                return Err(Error::Bad(format!(
                    "more than {GITHUB_MAX_PAGE} check-run pages"
                )));
            }
            let query = format!(
                "{}/commits/{head_sha}/check-runs?per_page={PAGE}&page={page}",
                path(repo)
            );
            let resp = self.cache.get(&self.client, &query)?;
            let runs = resp
                .get("check_runs")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::Bad(format!("check_runs array expected: {resp}")))?;
            let offset = out.len();
            for (idx, item) in runs.iter().enumerate() {
                out.push(github_check_of(item, offset + idx)?);
            }
            if runs.len() < PAGE {
                break;
            }
        }
        Ok(out)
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

    fn branch_head_tree(&self, repo: &Repo, branch: &str) -> Result<Option<String>, Error> {
        let encoded = path_segments(branch);
        match self
            .client
            .call("GET", &format!("{}/branches/{encoded}", path(repo)), None)
        {
            Ok(val) => val
                .pointer("/commit/commit/tree/sha")
                .and_then(Value::as_str)
                .map(|s| Some(s.to_owned()))
                .ok_or_else(|| Error::Bad(format!("branch without commit.commit.tree.sha: {val}"))),
            Err(Error::NotFound(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

fn mr_of(value: &Value) -> Result<MergeRequest, Error> {
    let bad = |what: &str| Error::Bad(format!("a pull request without {what}: {value}"));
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

fn comment_of(value: &Value) -> Result<Comment, Error> {
    let bad = |what: &str| Error::Bad(format!("a comment without {what}: {value}"));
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
        body: value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })
}

fn github_check_of(value: &Value, idx: usize) -> Result<CheckRun, Error> {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Bad(format!("check run without name: {value}")))?
        .to_owned();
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
            _ => CheckConclusion::Fail,
        }
    } else {
        CheckConclusion::Pending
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
