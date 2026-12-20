use jidoka_forge::http::{Client, ConditionalCache};
use jidoka_forge::{
    CheckConclusion, CheckRun, Comment, Error, Forge, Issue, MergeMethod, MergeRequest,
    MergeRequestState, Repo, RepoRules, map_merge_conflict, path_segments, strip_draft_prefix,
};
use serde_json::{Value, json};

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

fn issue_of(value: &Value) -> Result<Issue, Error> {
    let bad = |what: &str| Error::Bad(format!("an issue without {what}: {value}"));
    Ok(Issue {
        number: value
            .get("iid")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad("an iid"))?,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("a title"))?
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
                    "{}/issues?state=opened&per_page={PAGE}&page={page}",
                    project(repo)
                ),
            )?;
            let items = listing
                .as_array()
                .ok_or_else(|| Error::Bad(format!("a list of issues was expected: {listing}")))?;
            for item in items {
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
        let what = format!("{}/{}: {file}", repo.owner, repo.name);
        // GitLab names a file by its whole path as one segment, and a branch by a ref: HEAD is the default branch.
        let encoded = path_segments(file).replace('/', "%2F");
        match self.client.call(
            "GET",
            &format!("{}/repository/files/{encoded}?ref=HEAD", project(repo)),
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
        let listing = self.client.call(
            "GET",
            &format!(
                "{}/merge_requests?state=opened&source_branch={}",
                project(repo),
                path_segments(head_branch)
            ),
            None,
        )?;
        let items = jidoka_forge::json_array(&listing, "merge requests")?;
        items.first().map(mr_of).transpose()
    }

    fn merge_request(&self, repo: &Repo, number: u64) -> Result<MergeRequest, Error> {
        let value = self.client.call(
            "GET",
            &format!("{}/merge_requests/{number}", project(repo)),
            None,
        )?;
        mr_of(&value)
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
        let squash = method == MergeMethod::Squash;
        self.client
            .call(
                "PUT",
                &format!("{}/merge_requests/{number}/merge", project(repo)),
                Some(&json!({
                    "sha": expected_head_sha,
                    "squash": squash,
                })),
            )
            .map(drop)
            .map_err(map_merge_conflict)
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

    fn repo_rules(&self, repo: &Repo) -> Result<RepoRules, Error> {
        let info = self.client.call("GET", &project(repo), None)?;
        let default_branch = info
            .get("default_branch")
            .and_then(Value::as_str)
            .unwrap_or("main")
            .to_owned();
        let allowed = match info.get("merge_method").and_then(Value::as_str) {
            Some("ff") => vec![MergeMethod::FastForward],
            Some("rebase_merge") => vec![MergeMethod::Rebase],
            _ => vec![MergeMethod::Merge, MergeMethod::Squash],
        };
        let required_checks = if info
            .get("only_allow_merge_if_pipeline_succeeds")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            vec!["pipeline".to_owned()]
        } else {
            Vec::new()
        };
        Ok(RepoRules {
            default_branch,
            allowed_merge_methods: allowed,
            required_checks,
            require_up_to_date: false,
            require_signed_commits: false,
        })
    }

    fn check_runs(&self, repo: &Repo, head_sha: &str) -> Result<Vec<CheckRun>, Error> {
        let listing = self.cache.get(
            &self.client,
            &format!("{}/repository/commits/{head_sha}/statuses", project(repo)),
        )?;
        let items = jidoka_forge::json_array(&listing, "commit statuses")?;
        items
            .iter()
            .enumerate()
            .map(|(idx, item)| gitlab_status_of(item, idx))
            .collect()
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
            .ok_or_else(|| Error::Bad(format!("merge request changes array expected: {resp}")))?;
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

    fn branch_head_tree(&self, repo: &Repo, branch: &str) -> Result<Option<String>, Error> {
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
        let sha = branch_val
            .pointer("/commit/id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Bad(format!("branch without commit.id: {branch_val}")))?;
        let commit_val = self.client.call(
            "GET",
            &format!("{}/repository/commits/{sha}", project(repo)),
            None,
        )?;
        commit_val
            .get("tree_id")
            .or_else(|| commit_val.pointer("/tree/id"))
            .and_then(Value::as_str)
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| {
                Error::Bad(format!(
                    "GitLab REST commit response for {sha} does not include tree_id; commit root tree SHA is unavailable"
                ))
            })
    }
}

fn mr_of(value: &Value) -> Result<MergeRequest, Error> {
    let bad = |what: &str| Error::Bad(format!("a merge request without {what}: {value}"));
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
    let bad = |what: &str| Error::Bad(format!("a note without {what}: {value}"));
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
        .ok_or_else(|| Error::Bad(format!("commit status without name: {value}")))?
        .to_owned();
    let conclusion = match value.get("status").and_then(Value::as_str) {
        Some("success") => CheckConclusion::Pass,
        Some("failed" | "failure") => CheckConclusion::Fail,
        Some("skipped") => CheckConclusion::Skipped,
        Some("manual") => CheckConclusion::ActionRequired,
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
