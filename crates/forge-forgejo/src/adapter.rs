use std::collections::BTreeSet;

use jidoka_forge::http::{Client, ConditionalCache};
use jidoka_forge::{
    CheckConclusion, CheckRun, Comment, Error, Forge, Issue, MergeMethod, MergeRequest,
    MergeRequestState, Repo, RepoRules, map_merge_conflict, path_segments, strip_draft_prefix,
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

impl Forge for Forgejo {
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
        let listing = self.client.call(
            "GET",
            &format!("{}/pulls?state=open&limit={PAGE}", path(repo)),
            None,
        )?;
        let items = jidoka_forge::json_array(&listing, "pull requests")?;
        for item in items {
            let mr = mr_of(item)?;
            if mr.head_branch == head_branch {
                return Ok(Some(mr));
            }
        }
        Ok(None)
    }

    fn merge_request(&self, repo: &Repo, number: u64) -> Result<MergeRequest, Error> {
        let value = self
            .client
            .call("GET", &format!("{}/pulls/{number}", path(repo)), None)?;
        mr_of(&value)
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
        let do_style = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
            MergeMethod::FastForward => "fast-forward-only",
        };
        self.client
            .call(
                "POST",
                &format!("{}/pulls/{number}/merge", path(repo)),
                Some(&json!({
                    "Do": do_style,
                    "head_commit_id": expected_head_sha,
                })),
            )
            .map(drop)
            .map_err(map_merge_conflict)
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
            .get("allow_merge_commits")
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
        let prot_path = format!(
            "{}/branch_protections/{}",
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
            .and_then(|p| p.get("status_check_contexts"))
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            });
        let require_signed_commits = protection
            .as_ref()
            .and_then(|p| p.get("require_signed_commits"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(RepoRules {
            default_branch,
            allowed_merge_methods: allowed,
            required_checks,
            require_up_to_date: false,
            require_signed_commits,
        })
    }

    fn check_runs(&self, repo: &Repo, head_sha: &str) -> Result<Vec<CheckRun>, Error> {
        let listing = self.cache.get(
            &self.client,
            &format!("{}/commits/{head_sha}/statuses", path(repo)),
        )?;
        let items = jidoka_forge::json_array(&listing, "commit statuses")?;
        items
            .iter()
            .enumerate()
            .map(|(idx, item)| forgejo_status_of(item, idx))
            .collect()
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

    fn branch_head_tree(&self, repo: &Repo, branch: &str) -> Result<Option<String>, Error> {
        let encoded = path_segments(branch);
        let branch_val =
            match self
                .client
                .call("GET", &format!("{}/branches/{encoded}", path(repo)), None)
            {
                Ok(val) => val,
                Err(Error::NotFound(_)) => return Ok(None),
                Err(err) => return Err(err),
            };
        if let Some(tree) = branch_val
            .pointer("/commit/tree/sha")
            .and_then(Value::as_str)
        {
            return Ok(Some(tree.to_owned()));
        }
        let sha = branch_val
            .pointer("/commit/id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Bad(format!("branch without commit.id: {branch_val}")))?;
        let commit_val =
            self.client
                .call("GET", &format!("{}/git/commits/{sha}", path(repo)), None)?;
        commit_val
            .pointer("/commit/tree/sha")
            .or_else(|| commit_val.pointer("/tree/sha"))
            .and_then(Value::as_str)
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| Error::Bad(format!("commit without tree.sha: {commit_val}")))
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

fn forgejo_status_of(value: &Value, idx: usize) -> Result<CheckRun, Error> {
    let name = value
        .get("context")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Bad(format!("commit status without context: {value}")))?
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
